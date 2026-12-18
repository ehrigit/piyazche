//! User-space write segmentation of the initial TLS ClientHello.
//!
//! When the first bytes a client sends are one complete, well-formed TLS
//! ClientHello record, that record is written to the destination in several
//! application-level writes of `fragment_size` bytes, with `fragment_delay`
//! between writes. The bytes are not changed, and their order is kept.
//!
//! What this is not:
//!
//! - An application write is not a TCP segment. The operating system and the
//!   TCP stack decide segment boundaries (Nagle, coalescing, offload). Nothing
//!   here promises that the destination or any middlebox sees these writes as
//!   separate packets. Counters count application writes only.
//! - This is not DPI circumvention, and it has not been measured against any
//!   real middlebox.
//!
//! Anything that is not a complete, well-formed ClientHello is forwarded
//! unchanged, and the reason is reported. Nothing is dropped, rewritten, or
//! buffered past the TLS record limit.

use std::io::{self, Read, Write};
use std::ops::Range;
use std::thread;
use std::time::{Duration, Instant};

use crate::shutdown::Shutdown;

/// Largest TLS plaintext record body (RFC 8446 §5.1).
pub const MAX_RECORD_BYTES: usize = 16_384;
/// TLS record header: type, version, length.
const RECORD_HEADER_BYTES: usize = 5;
/// Most bytes this module ever holds before deciding.
pub const MAX_FIRST_FLIGHT_BYTES: usize = RECORD_HEADER_BYTES + MAX_RECORD_BYTES;
/// Most application writes one ClientHello may be split into. Larger fragment
/// sizes are used when needed to stay under this limit, which bounds the total
/// delay a connection can incur.
pub const MAX_WRITES: usize = 64;

/// Allowed `fragment_size` range, in bytes.
pub const FRAGMENT_SIZE_RANGE: (u32, u32) = (1, 1_024);
/// Allowed `fragment_delay_ms` range, in milliseconds.
pub const FRAGMENT_DELAY_RANGE_MS: (u32, u32) = (0, 250);

const CONTENT_TYPE_HANDSHAKE: u8 = 0x16;
const HANDSHAKE_CLIENT_HELLO: u8 = 0x01;
/// Granularity at which waits notice a shutdown request.
const SHUTDOWN_SLICE: Duration = Duration::from_millis(50);

/// Validated parameters for the segmentation strategy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SegmentationSettings {
    /// Size of each application write, in bytes.
    pub fragment_size: usize,
    /// Pause between consecutive writes.
    pub fragment_delay: Duration,
}

/// Why a settings value was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsError {
    FragmentSize,
    FragmentDelay,
}

impl SegmentationSettings {
    /// Validates the values. The coordinator calls this too, so an
    /// out-of-range value cannot reach the data path even if config checks
    /// were bypassed.
    pub fn new(fragment_size: u32, fragment_delay_ms: u32) -> Result<Self, SettingsError> {
        if !(FRAGMENT_SIZE_RANGE.0..=FRAGMENT_SIZE_RANGE.1).contains(&fragment_size) {
            return Err(SettingsError::FragmentSize);
        }
        if !(FRAGMENT_DELAY_RANGE_MS.0..=FRAGMENT_DELAY_RANGE_MS.1).contains(&fragment_delay_ms) {
            return Err(SettingsError::FragmentDelay);
        }
        Ok(Self {
            fragment_size: usize::try_from(fragment_size).unwrap_or(usize::MAX),
            fragment_delay: Duration::from_millis(u64::from(fragment_delay_ms)),
        })
    }
}

/// Why the first client bytes were forwarded without segmentation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// The first byte or version is not a TLS handshake record.
    NotTls,
    /// A TLS handshake record, but not a ClientHello.
    NotClientHello,
    /// The record or ClientHello structure is inconsistent.
    Malformed,
    /// The record length exceeds the TLS limit.
    Oversized,
    /// The ClientHello continues in another record. It is not split.
    SpansRecords,
    /// The client closed the connection before one full record arrived.
    Incomplete,
    /// No complete record arrived within the wait limit.
    Timeout,
}

impl SkipReason {
    /// Every reason, in a fixed order, for counters.
    pub const ALL: [SkipReason; 7] = [
        SkipReason::NotTls,
        SkipReason::NotClientHello,
        SkipReason::Malformed,
        SkipReason::Oversized,
        SkipReason::SpansRecords,
        SkipReason::Incomplete,
        SkipReason::Timeout,
    ];

    /// Position in [`SkipReason::ALL`].
    pub const fn index(self) -> usize {
        match self {
            Self::NotTls => 0,
            Self::NotClientHello => 1,
            Self::Malformed => 2,
            Self::Oversized => 3,
            Self::SpansRecords => 4,
            Self::Incomplete => 5,
            Self::Timeout => 6,
        }
    }

    /// Stable identifier for logs.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotTls => "not_tls",
            Self::NotClientHello => "not_client_hello",
            Self::Malformed => "malformed",
            Self::Oversized => "oversized",
            Self::SpansRecords => "spans_records",
            Self::Incomplete => "incomplete",
            Self::Timeout => "timeout",
        }
    }
}

/// Result of looking at the bytes received so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Inspection {
    /// More bytes are needed before the decision can be made.
    NeedMore,
    /// One complete, valid ClientHello record. `record_len` includes the header.
    Eligible { record_len: usize },
    /// Forward the bytes unchanged, for this reason.
    Skip(SkipReason),
}

/// Decides whether `buffer` begins with a complete, well-formed ClientHello
/// record. Pure, so every rule can be tested without sockets.
pub fn inspect(buffer: &[u8]) -> Inspection {
    let Some(&first) = buffer.first() else {
        return Inspection::NeedMore;
    };
    if first != CONTENT_TYPE_HANDSHAKE {
        return Inspection::Skip(SkipReason::NotTls);
    }
    if buffer.len() < 2 {
        return Inspection::NeedMore;
    }
    if buffer[1] != 0x03 {
        return Inspection::Skip(SkipReason::NotTls);
    }
    if buffer.len() < RECORD_HEADER_BYTES {
        return Inspection::NeedMore;
    }
    let record_len = usize::from(u16::from_be_bytes([buffer[3], buffer[4]]));
    if record_len > MAX_RECORD_BYTES {
        return Inspection::Skip(SkipReason::Oversized);
    }
    // A handshake header is four bytes; anything shorter cannot hold one.
    if record_len < 4 {
        return Inspection::Skip(SkipReason::Malformed);
    }
    if buffer.len() < RECORD_HEADER_BYTES + 1 {
        return Inspection::NeedMore;
    }
    if buffer[5] != HANDSHAKE_CLIENT_HELLO {
        return Inspection::Skip(SkipReason::NotClientHello);
    }
    if buffer.len() < RECORD_HEADER_BYTES + 4 {
        return Inspection::NeedMore;
    }
    let handshake_len =
        usize::from(buffer[6]) << 16 | usize::from(buffer[7]) << 8 | usize::from(buffer[8]);
    if handshake_len + 4 > record_len {
        return Inspection::Skip(SkipReason::SpansRecords);
    }
    let total = RECORD_HEADER_BYTES + record_len;
    if buffer.len() < total {
        return Inspection::NeedMore;
    }
    if handshake_len + 4 != record_len {
        return Inspection::Skip(SkipReason::Malformed);
    }
    if !valid_client_hello(&buffer[RECORD_HEADER_BYTES + 4..total]) {
        return Inspection::Skip(SkipReason::Malformed);
    }
    Inspection::Eligible { record_len: total }
}

/// Checks the ClientHello body structure (RFC 8446 §4.1.2). Lengths only: no
/// extension values are interpreted, and no field is changed.
fn valid_client_hello(body: &[u8]) -> bool {
    // legacy_version (2) and random (32).
    let mut pos = 34usize;
    if body.len() < pos + 1 {
        return false;
    }
    // legacy_session_id: at most 32 bytes.
    let session_id = usize::from(body[pos]);
    if session_id > 32 {
        return false;
    }
    pos += 1 + session_id;
    // cipher_suites: non-empty, even length.
    if body.len() < pos + 2 {
        return false;
    }
    let suites = usize::from(u16::from_be_bytes([body[pos], body[pos + 1]]));
    if suites == 0 || suites % 2 != 0 {
        return false;
    }
    pos += 2 + suites;
    // legacy_compression_methods: at least one byte.
    if body.len() < pos + 1 {
        return false;
    }
    let compression = usize::from(body[pos]);
    if compression == 0 {
        return false;
    }
    pos += 1 + compression;
    // Extensions are optional, but when present their length must match exactly.
    if pos == body.len() {
        return true;
    }
    if body.len() < pos + 2 {
        return false;
    }
    let extensions = usize::from(u16::from_be_bytes([body[pos], body[pos + 1]]));
    pos + 2 + extensions == body.len()
}

/// The ranges of `total` bytes to write, each at most `fragment_size` long,
/// capped at [`MAX_WRITES`] writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fragments {
    pub ranges: Vec<Range<usize>>,
    /// True when `fragment_size` had to be raised to respect [`MAX_WRITES`].
    pub capped: bool,
}

/// Splits `total` bytes into consecutive ranges.
pub fn fragment_ranges(total: usize, fragment_size: usize) -> Fragments {
    let minimum_for_cap = total.div_ceil(MAX_WRITES);
    let size = fragment_size.max(minimum_for_cap).max(1);
    let mut ranges = Vec::new();
    let mut start = 0;
    while start < total {
        let end = (start + size).min(total);
        ranges.push(start..end);
        start = end;
    }
    Fragments {
        ranges,
        capped: minimum_for_cap > fragment_size,
    }
}

/// What the first-flight step did with the client's opening bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirstFlightOutcome {
    /// The ClientHello was written in `writes` application writes.
    Applied { writes: u32 },
    /// The bytes were forwarded unchanged.
    Skipped(SkipReason),
    /// Shutdown was requested before the step finished.
    Stopped,
    /// A socket operation failed.
    Failed(io::ErrorKind),
}

/// Result of the first-flight step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FirstFlight {
    pub outcome: FirstFlightOutcome,
    /// Bytes written to the destination in this step, in any mode.
    pub forwarded: u64,
}

/// Reads the client's opening bytes, then either segments a ClientHello or
/// forwards everything unchanged.
///
/// `wait` bounds how long the step may wait for a complete record. The bytes
/// are never held past that, and never discarded: on any decision that is not
/// "applied", every byte received so far is written unchanged. `writer` gets
/// exactly the bytes read, in the same order.
pub fn apply_first_flight<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    settings: SegmentationSettings,
    wait: Duration,
    shutdown: &Shutdown,
) -> FirstFlight {
    let deadline = Instant::now() + wait;
    let mut buffer: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 2048];

    // Nothing has been written to `writer` yet, so the running total starts at
    // zero. Every exit below returns the total of bytes actually written.
    loop {
        match inspect(&buffer) {
            Inspection::Eligible { record_len } => {
                return apply(writer, &buffer, record_len, settings, shutdown, 0);
            }
            Inspection::Skip(reason) => {
                return forward_unchanged(writer, &buffer, reason, 0, shutdown);
            }
            Inspection::NeedMore => {}
        }

        if shutdown.is_requested() {
            return FirstFlight {
                outcome: FirstFlightOutcome::Stopped,
                forwarded: 0,
            };
        }
        if Instant::now() >= deadline {
            return forward_unchanged(writer, &buffer, SkipReason::Timeout, 0, shutdown);
        }

        // `NeedMore` never asks for more than a full record, so this cannot
        // grow past MAX_FIRST_FLIGHT_BYTES.
        let room = (MAX_FIRST_FLIGHT_BYTES - buffer.len()).min(chunk.len());
        match reader.read(&mut chunk[..room]) {
            Ok(0) => {
                return forward_unchanged(writer, &buffer, SkipReason::Incomplete, 0, shutdown)
            }
            Ok(n) => buffer.extend_from_slice(&chunk[..n]),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) => {}
            Err(error) => {
                return FirstFlight {
                    outcome: FirstFlightOutcome::Failed(error.kind()),
                    forwarded: 0,
                };
            }
        }
    }
}

/// Writes all of `buffer`, counting the bytes the writer accepted, including
/// those accepted before a failure. Returns the count and the outcome.
pub(crate) fn write_counted<W: Write>(writer: &mut W, buffer: &[u8]) -> (u64, io::Result<()>) {
    let mut done = 0usize;
    while done < buffer.len() {
        match writer.write(&buffer[done..]) {
            Ok(0) => return (done as u64, Err(io::Error::from(io::ErrorKind::WriteZero))),
            Ok(n) => done += n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return (done as u64, Err(error)),
        }
    }
    (done as u64, Ok(()))
}

/// Maps a failed write to its outcome. A write that failed because shutdown
/// was requested is a stop, not a failure.
fn write_failure(error: &io::Error, shutdown: &Shutdown) -> FirstFlightOutcome {
    if shutdown.is_requested() {
        FirstFlightOutcome::Stopped
    } else {
        FirstFlightOutcome::Failed(error.kind())
    }
}

fn apply<W: Write>(
    writer: &mut W,
    buffer: &[u8],
    record_len: usize,
    settings: SegmentationSettings,
    shutdown: &Shutdown,
    mut forwarded: u64,
) -> FirstFlight {
    let fragments = fragment_ranges(record_len, settings.fragment_size);
    let mut writes = 0u32;
    for (index, range) in fragments.ranges.iter().enumerate() {
        if index > 0 && !pause(settings.fragment_delay, shutdown) {
            return FirstFlight {
                outcome: FirstFlightOutcome::Stopped,
                forwarded,
            };
        }
        let (wrote, result) = write_counted(writer, &buffer[range.clone()]);
        forwarded += wrote;
        if let Err(error) = result {
            return FirstFlight {
                outcome: write_failure(&error, shutdown),
                forwarded,
            };
        }
        writes += 1;
    }

    // Bytes after the ClientHello belong to the ordinary stream.
    let rest = &buffer[record_len..];
    if !rest.is_empty() {
        let (wrote, result) = write_counted(writer, rest);
        forwarded += wrote;
        if let Err(error) = result {
            return FirstFlight {
                outcome: write_failure(&error, shutdown),
                forwarded,
            };
        }
    }
    FirstFlight {
        outcome: FirstFlightOutcome::Applied { writes },
        forwarded,
    }
}

fn forward_unchanged<W: Write>(
    writer: &mut W,
    buffer: &[u8],
    reason: SkipReason,
    forwarded: u64,
    shutdown: &Shutdown,
) -> FirstFlight {
    let (wrote, result) = write_counted(writer, buffer);
    let forwarded = forwarded + wrote;
    match result {
        Ok(()) => FirstFlight {
            outcome: FirstFlightOutcome::Skipped(reason),
            forwarded,
        },
        // The bytes already accepted are counted, and nothing more is sent.
        Err(error) => FirstFlight {
            outcome: write_failure(&error, shutdown),
            forwarded,
        },
    }
}

/// Sleeps for `delay`, in slices, so shutdown is noticed promptly. Returns
/// false when shutdown was requested.
fn pause(delay: Duration, shutdown: &Shutdown) -> bool {
    let end = Instant::now() + delay;
    loop {
        if shutdown.is_requested() {
            return false;
        }
        let now = Instant::now();
        if now >= end {
            return true;
        }
        thread::sleep((end - now).min(SHUTDOWN_SLICE));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// Builds a ClientHello record with `extensions_len` bytes of extensions.
    /// `sid` is the session-id length.
    fn client_hello_record(sid: usize, extensions: Option<usize>) -> Vec<u8> {
        let mut body = vec![0x03, 0x03];
        body.extend(std::iter::repeat_n(0xAB, 32));
        body.push(u8::try_from(sid).unwrap());
        body.extend(std::iter::repeat_n(0xCD, sid));
        body.extend_from_slice(&[0x00, 0x04, 0x13, 0x01, 0x13, 0x02]);
        body.extend_from_slice(&[0x01, 0x00]);
        if let Some(len) = extensions {
            body.extend_from_slice(&u16::try_from(len).unwrap().to_be_bytes());
            body.extend(std::iter::repeat_n(0xEE, len));
        }
        let mut handshake = vec![HANDSHAKE_CLIENT_HELLO];
        let len = body.len();
        handshake.extend_from_slice(&[(len >> 16) as u8, (len >> 8) as u8, len as u8]);
        handshake.extend_from_slice(&body);
        let mut record = vec![0x16, 0x03, 0x01];
        record.extend_from_slice(&u16::try_from(handshake.len()).unwrap().to_be_bytes());
        record.extend_from_slice(&handshake);
        record
    }

    fn settings(size: u32, delay_ms: u32) -> SegmentationSettings {
        SegmentationSettings::new(size, delay_ms).unwrap()
    }

    /// Records every individual `write` call, so write counts are exact.
    #[derive(Default)]
    struct Recorder {
        writes: Vec<Vec<u8>>,
        /// When set, notified as soon as the first write lands, so a test
        /// can act at that exact moment instead of sleeping a guessed
        /// interval and hoping the schedule cooperates.
        first_write: Option<std::sync::mpsc::Sender<()>>,
    }

    impl Write for Recorder {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.writes.push(buf.to_vec());
            if let Some(signal) = self.first_write.take() {
                let _ = signal.send(());
            }
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Recorder {
        fn concatenated(&self) -> Vec<u8> {
            self.writes.concat()
        }
    }

    // ---- settings ----

    #[test]
    fn settings_accept_the_documented_ranges_and_refuse_outside_them() {
        assert!(SegmentationSettings::new(1, 0).is_ok());
        assert!(SegmentationSettings::new(1_024, 250).is_ok());
        assert_eq!(
            SegmentationSettings::new(0, 0),
            Err(SettingsError::FragmentSize)
        );
        assert_eq!(
            SegmentationSettings::new(1_025, 0),
            Err(SettingsError::FragmentSize)
        );
        assert_eq!(
            SegmentationSettings::new(8, 251),
            Err(SettingsError::FragmentDelay)
        );
    }

    // ---- inspection ----

    #[test]
    fn empty_input_needs_more() {
        assert_eq!(inspect(&[]), Inspection::NeedMore);
    }

    #[test]
    fn partial_headers_need_more_until_the_decision_is_possible() {
        let record = client_hello_record(0, None);
        for len in 1..RECORD_HEADER_BYTES + 4 {
            assert_eq!(inspect(&record[..len]), Inspection::NeedMore, "len {len}");
        }
    }

    #[test]
    fn a_complete_record_is_eligible_with_its_full_length() {
        let record = client_hello_record(32, Some(20));
        assert_eq!(
            inspect(&record),
            Inspection::Eligible {
                record_len: record.len()
            }
        );
    }

    #[test]
    fn a_record_missing_its_tail_needs_more() {
        let record = client_hello_record(0, Some(8));
        assert_eq!(inspect(&record[..record.len() - 1]), Inspection::NeedMore);
    }

    #[test]
    fn a_client_hello_without_extensions_is_eligible() {
        let record = client_hello_record(0, None);
        assert!(matches!(inspect(&record), Inspection::Eligible { .. }));
    }

    #[test]
    fn non_tls_input_is_skipped_as_not_tls() {
        assert_eq!(
            inspect(b"GET / HTTP/1.1\r\n"),
            Inspection::Skip(SkipReason::NotTls)
        );
        assert_eq!(
            inspect(&[0x17, 0x03, 0x03]),
            Inspection::Skip(SkipReason::NotTls)
        );
        assert_eq!(inspect(&[0x16, 0x02]), Inspection::Skip(SkipReason::NotTls));
    }

    #[test]
    fn a_tls_record_that_is_not_a_client_hello_is_skipped() {
        let mut record = client_hello_record(0, None);
        record[5] = 0x02; // ServerHello
        assert_eq!(
            inspect(&record),
            Inspection::Skip(SkipReason::NotClientHello)
        );
    }

    #[test]
    fn oversized_and_empty_record_lengths_are_refused() {
        let mut oversized = client_hello_record(0, None);
        oversized[3..5].copy_from_slice(&((MAX_RECORD_BYTES + 1) as u16).to_be_bytes());
        assert_eq!(inspect(&oversized), Inspection::Skip(SkipReason::Oversized));

        let mut empty = client_hello_record(0, None);
        empty[3..5].copy_from_slice(&0u16.to_be_bytes());
        assert_eq!(inspect(&empty), Inspection::Skip(SkipReason::Malformed));
    }

    #[test]
    fn a_record_at_the_size_limit_is_accepted_and_one_byte_more_is_not() {
        // Handshake body of MAX_RECORD_BYTES - 4 bytes, built by padding extensions.
        let base = client_hello_record(0, Some(0));
        let body_now = base.len() - RECORD_HEADER_BYTES - 4;
        let extra = MAX_RECORD_BYTES - 4 - body_now;
        let at_limit = client_hello_record(0, Some(extra));
        assert_eq!(at_limit.len() - RECORD_HEADER_BYTES, MAX_RECORD_BYTES);
        assert!(matches!(inspect(&at_limit), Inspection::Eligible { .. }));

        let mut over = at_limit.clone();
        over[3..5].copy_from_slice(&((MAX_RECORD_BYTES + 1) as u16).to_be_bytes());
        assert_eq!(inspect(&over), Inspection::Skip(SkipReason::Oversized));
    }

    #[test]
    fn a_handshake_message_longer_than_its_record_spans_records() {
        let mut record = client_hello_record(0, Some(8));
        // Shrink the record so the handshake message no longer fits in it.
        let record_len = record.len() - RECORD_HEADER_BYTES - 10;
        record[3..5].copy_from_slice(&u16::try_from(record_len).unwrap().to_be_bytes());
        assert_eq!(
            inspect(&record[..RECORD_HEADER_BYTES + record_len]),
            Inspection::Skip(SkipReason::SpansRecords)
        );
    }

    #[test]
    fn inconsistent_lengths_are_malformed() {
        // Record longer than the handshake message.
        let mut trailing = client_hello_record(0, Some(8));
        trailing.extend_from_slice(&[0, 0, 0]);
        let len = trailing.len() - RECORD_HEADER_BYTES;
        trailing[3..5].copy_from_slice(&u16::try_from(len).unwrap().to_be_bytes());
        assert_eq!(inspect(&trailing), Inspection::Skip(SkipReason::Malformed));
    }

    #[test]
    fn structurally_invalid_client_hellos_are_malformed() {
        // Session id longer than 32 bytes.
        let mut bad_sid = client_hello_record(0, None);
        bad_sid[RECORD_HEADER_BYTES + 4 + 34] = 33;
        assert_eq!(inspect(&bad_sid), Inspection::Skip(SkipReason::Malformed));

        // Odd cipher-suite length.
        let mut odd_suites = client_hello_record(0, None);
        let suites_at = RECORD_HEADER_BYTES + 4 + 35;
        odd_suites[suites_at + 1] = 0x03;
        assert_eq!(
            inspect(&odd_suites),
            Inspection::Skip(SkipReason::Malformed)
        );

        // Extension length that does not match the remaining bytes.
        let mut bad_ext = client_hello_record(0, Some(8));
        let ext_len_at = bad_ext.len() - 8 - 2;
        bad_ext[ext_len_at + 1] = 0x09;
        assert_eq!(inspect(&bad_ext), Inspection::Skip(SkipReason::Malformed));
    }

    // ---- fragmentation ----

    #[test]
    fn empty_input_produces_no_fragments() {
        let plan = fragment_ranges(0, 16);
        assert!(plan.ranges.is_empty());
        assert!(!plan.capped);
    }

    #[test]
    fn input_smaller_than_the_fragment_size_is_one_write() {
        let plan = fragment_ranges(10, 16);
        assert_eq!(plan.ranges, vec![0..10]);
    }

    #[test]
    fn input_exactly_the_fragment_size_is_one_write() {
        let plan = fragment_ranges(16, 16);
        assert_eq!(plan.ranges, vec![0..16]);
    }

    #[test]
    fn input_larger_than_the_fragment_size_is_split_in_order_without_gaps() {
        let plan = fragment_ranges(40, 16);
        assert_eq!(plan.ranges, vec![0..16, 16..32, 32..40]);
        assert!(!plan.capped);
    }

    #[test]
    fn fragment_size_is_raised_when_the_write_count_would_exceed_the_cap() {
        let total = MAX_FIRST_FLIGHT_BYTES;
        let plan = fragment_ranges(total, 1);
        assert!(plan.capped);
        assert!(plan.ranges.len() <= MAX_WRITES);
        assert_eq!(plan.ranges.iter().map(|r| r.len()).sum::<usize>(), total);
        assert_eq!(plan.ranges.first().unwrap().start, 0);
        assert_eq!(plan.ranges.last().unwrap().end, total);
    }

    // ---- first-flight behaviour ----

    #[test]
    fn a_client_hello_is_written_in_fragments_and_reassembles_exactly() {
        let record = client_hello_record(32, Some(64));
        let mut reader = Cursor::new(record.clone());
        let mut writer = Recorder::default();
        let result = apply_first_flight(
            &mut reader,
            &mut writer,
            settings(16, 0),
            Duration::from_secs(5),
            &Shutdown::new(),
        );

        let expected_writes = record.len().div_ceil(16) as u32;
        assert_eq!(
            result.outcome,
            FirstFlightOutcome::Applied {
                writes: expected_writes
            }
        );
        assert_eq!(writer.writes.len(), expected_writes as usize);
        assert_eq!(
            writer.concatenated(),
            record,
            "bytes must be unchanged and ordered"
        );
        assert_eq!(result.forwarded, record.len() as u64);
        assert!(writer.writes.iter().all(|w| w.len() <= 16));
    }

    #[test]
    fn bytes_after_the_client_hello_follow_it_unchanged() {
        let record = client_hello_record(0, Some(8));
        let mut stream = record.clone();
        stream.extend_from_slice(b"application data after the hello");
        let mut reader = Cursor::new(stream.clone());
        let mut writer = Recorder::default();
        let result = apply_first_flight(
            &mut reader,
            &mut writer,
            settings(32, 0),
            Duration::from_secs(5),
            &Shutdown::new(),
        );
        assert!(matches!(result.outcome, FirstFlightOutcome::Applied { .. }));
        assert_eq!(writer.concatenated(), stream);
        // The trailing bytes are one ordinary write, not part of the count.
        let last = writer.writes.last().unwrap();
        assert_eq!(last.as_slice(), b"application data after the hello");
    }

    #[test]
    fn forwarded_equals_the_bytes_actually_written_including_trailing_data() {
        let record = client_hello_record(0, Some(8));
        let mut stream = record.clone();
        stream.extend_from_slice(b"tail");
        let mut writer = Recorder::default();
        let result = apply_first_flight(
            &mut Cursor::new(stream.clone()),
            &mut writer,
            settings(24, 0),
            Duration::from_secs(5),
            &Shutdown::new(),
        );
        assert_eq!(result.forwarded, writer.concatenated().len() as u64);
        assert_eq!(result.forwarded, stream.len() as u64);
    }

    /// Accepts `ok_writes` writes, then fails. Used to check that `forwarded`
    /// counts only the bytes that really reached the writer.
    struct FailAfter {
        ok_writes: usize,
        accepted: Vec<u8>,
    }

    impl Write for FailAfter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if self.ok_writes == 0 {
                return Err(io::Error::from(io::ErrorKind::BrokenPipe));
            }
            self.ok_writes -= 1;
            self.accepted.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_write_failure_midway_reports_exactly_the_bytes_already_written() {
        let record = client_hello_record(32, Some(64));
        let mut writer = FailAfter {
            ok_writes: 2,
            accepted: Vec::new(),
        };
        let result = apply_first_flight(
            &mut Cursor::new(record.clone()),
            &mut writer,
            settings(16, 0),
            Duration::from_secs(5),
            &Shutdown::new(),
        );
        assert_eq!(
            result.outcome,
            FirstFlightOutcome::Failed(io::ErrorKind::BrokenPipe)
        );
        assert_eq!(result.forwarded, 32);
        assert_eq!(writer.accepted, record[..32].to_vec(), "prefix is exact");
    }

    #[test]
    fn a_stop_during_the_delay_reports_exactly_the_bytes_already_written() {
        let record = client_hello_record(32, Some(64));
        let shutdown = Shutdown::new();
        let stopper = shutdown.clone();
        // Stop while the delay before the second write is in progress:
        // the recorder signals the first write, and the stopper requests
        // shutdown at that moment rather than after a guessed sleep.
        let (first_tx, first_rx) = std::sync::mpsc::channel::<()>();
        let handle = std::thread::spawn(move || {
            let _ = first_rx.recv();
            stopper.request();
        });
        let mut writer = Recorder {
            first_write: Some(first_tx),
            ..Default::default()
        };
        let result = apply_first_flight(
            &mut Cursor::new(record.clone()),
            &mut writer,
            settings(16, 250),
            Duration::from_secs(5),
            &shutdown,
        );
        handle.join().unwrap();
        assert_eq!(result.outcome, FirstFlightOutcome::Stopped);
        assert_eq!(
            writer.writes.len(),
            1,
            "only the first fragment was written"
        );
        assert_eq!(result.forwarded, writer.concatenated().len() as u64);
    }

    #[test]
    fn non_tls_input_is_forwarded_unchanged_and_reported() {
        let request = b"GET / HTTP/1.1\r\nHost: example\r\n\r\n".to_vec();
        let mut reader = Cursor::new(request.clone());
        let mut writer = Recorder::default();
        let result = apply_first_flight(
            &mut reader,
            &mut writer,
            settings(8, 0),
            Duration::from_secs(5),
            &Shutdown::new(),
        );
        assert_eq!(
            result.outcome,
            FirstFlightOutcome::Skipped(SkipReason::NotTls)
        );
        assert_eq!(writer.concatenated(), request);
    }

    #[test]
    fn a_client_that_closes_mid_record_gets_its_partial_bytes_forwarded() {
        let record = client_hello_record(0, Some(8));
        let partial = record[..record.len() / 2].to_vec();
        let mut reader = Cursor::new(partial.clone());
        let mut writer = Recorder::default();
        let result = apply_first_flight(
            &mut reader,
            &mut writer,
            settings(8, 0),
            Duration::from_secs(5),
            &Shutdown::new(),
        );
        assert_eq!(
            result.outcome,
            FirstFlightOutcome::Skipped(SkipReason::Incomplete)
        );
        assert_eq!(writer.concatenated(), partial, "no byte may be discarded");
    }

    #[test]
    fn a_client_that_sends_nothing_is_skipped_with_no_writes_after_the_wait() {
        let mut reader = SilentReader;
        let mut writer = Recorder::default();
        let started = Instant::now();
        let result = apply_first_flight(
            &mut reader,
            &mut writer,
            settings(8, 0),
            Duration::from_millis(120),
            &Shutdown::new(),
        );
        assert_eq!(
            result.outcome,
            FirstFlightOutcome::Skipped(SkipReason::Timeout)
        );
        assert!(writer.writes.is_empty());
        assert!(started.elapsed() >= Duration::from_millis(120));
        assert!(started.elapsed() < Duration::from_secs(5), "must not hang");
    }

    #[test]
    fn a_stall_after_partial_bytes_forwards_them_at_the_timeout() {
        let record = client_hello_record(0, Some(8));
        let mut reader = StallAfter {
            data: record[..7].to_vec(),
            sent: false,
        };
        let mut writer = Recorder::default();
        let result = apply_first_flight(
            &mut reader,
            &mut writer,
            settings(8, 0),
            Duration::from_millis(150),
            &Shutdown::new(),
        );
        assert_eq!(
            result.outcome,
            FirstFlightOutcome::Skipped(SkipReason::Timeout)
        );
        assert_eq!(writer.concatenated(), record[..7].to_vec());
    }

    #[test]
    fn the_delay_is_applied_between_writes_and_not_after_the_last() {
        let record = client_hello_record(0, Some(8));
        let writes = record.len().div_ceil(32);
        let mut reader = Cursor::new(record.clone());
        let mut writer = Recorder::default();
        let started = Instant::now();
        let result = apply_first_flight(
            &mut reader,
            &mut writer,
            settings(32, 20),
            Duration::from_secs(5),
            &Shutdown::new(),
        );
        let elapsed = started.elapsed();
        assert_eq!(
            result.outcome,
            FirstFlightOutcome::Applied {
                writes: writes as u32
            }
        );
        // Lower bound only: sleeps may be longer on a loaded machine.
        let minimum = Duration::from_millis(20 * (writes as u64 - 1));
        assert!(elapsed >= minimum, "elapsed {elapsed:?} < {minimum:?}");
    }

    #[test]
    fn shutdown_during_the_delay_stops_the_step() {
        let record = client_hello_record(0, Some(8));
        let mut reader = Cursor::new(record);
        let shutdown = Shutdown::new();
        let flag = shutdown.clone();
        // Same synchronization as the sibling test: act on the first
        // write's signal, not on a sleep that a loaded machine can miss.
        let (first_tx, first_rx) = std::sync::mpsc::channel::<()>();
        let mut writer = Recorder {
            first_write: Some(first_tx),
            ..Default::default()
        };
        let stopper = thread::spawn(move || {
            let _ = first_rx.recv();
            flag.request();
        });
        let started = Instant::now();
        let result = apply_first_flight(
            &mut reader,
            &mut writer,
            settings(8, 250),
            Duration::from_secs(10),
            &shutdown,
        );
        stopper.join().unwrap();
        assert_eq!(result.outcome, FirstFlightOutcome::Stopped);
        // The step must stop well before the 250 ms pause would have ended.
        assert!(
            started.elapsed() < Duration::from_millis(240),
            "delay must not hold shutdown"
        );
        assert_eq!(
            writer.writes.len(),
            1,
            "only the first fragment was written"
        );
    }

    #[test]
    fn a_write_failure_is_reported_not_hidden() {
        struct Broken;
        impl Write for Broken {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::new(io::ErrorKind::BrokenPipe, "gone"))
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let record = client_hello_record(0, Some(8));
        let mut reader = Cursor::new(record);
        let result = apply_first_flight(
            &mut reader,
            &mut Broken,
            settings(8, 0),
            Duration::from_secs(5),
            &Shutdown::new(),
        );
        assert_eq!(
            result.outcome,
            FirstFlightOutcome::Failed(io::ErrorKind::BrokenPipe)
        );
    }

    /// Never returns data and never ends: every read times out.
    struct SilentReader;
    impl Read for SilentReader {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            thread::sleep(Duration::from_millis(10));
            Err(io::Error::new(io::ErrorKind::TimedOut, "idle"))
        }
    }

    /// Returns `data` once, then times out forever.
    struct StallAfter {
        data: Vec<u8>,
        sent: bool,
    }
    impl Read for StallAfter {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if self.sent {
                thread::sleep(Duration::from_millis(10));
                return Err(io::Error::new(io::ErrorKind::TimedOut, "idle"));
            }
            self.sent = true;
            let n = self.data.len().min(buffer.len());
            buffer[..n].copy_from_slice(&self.data[..n]);
            Ok(n)
        }
    }
}
