//! Opening audio for playback without trusting it.
//!
//! The decoders are strict about music but not about sizes: some damaged
//! files make them panic or ask for more memory than there is, which would
//! end the whole program. Files are therefore checked before a decoder sees
//! them, and a decoder that panics all the same only ends its track.

use std::io::{self, Read, Seek, SeekFrom};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::Duration;

use rodio::source::SeekError;
use rodio::{ChannelCount, Decoder, SampleRate, Source};

use crate::source::{MediaInput, ReadSeek};

const DAMAGED: &str = "the file is damaged or not in a format Canora can play";
/// No single element of an audio file is larger, apart from the audio.
const MAX_ELEMENT: u64 = 256 * 1024 * 1024;
/// Containers inside containers; more than any real file has.
const MAX_DEPTH: usize = 12;

/// Build a decoder for `input`.
pub fn open(input: MediaInput) -> Result<Careful, String> {
    let MediaInput { reader, len, hint } = input;
    guarded(move || {
        let (reader, len) = prepare(reader, len)?;
        let mut builder = Decoder::builder()
            .with_data(reader)
            .with_seekable(true)
            .with_gapless(true);
        if let Some(len) = len {
            builder = builder.with_byte_len(len);
        }
        if let Some(hint) = &hint {
            builder = builder.with_hint(hint);
        }
        let inner = builder.build().map_err(|e| {
            let detail = e.to_string();
            if detail.to_lowercase().contains("unsupported") || detail.contains("probe") {
                DAMAGED.to_string()
            } else {
                format!("the file could not be read ({detail})")
            }
        })?;
        Ok(Careful {
            channels: inner.channels(),
            rate: inner.sample_rate(),
            inner,
            broken: false,
        })
    })
}

/// Run `work` and turn a panic in it into an error.
pub fn guarded<T>(work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(|_| Err(DAMAGED.into()))
}

/// Check the structure and leave out a leading ID3 tag: the tags are in the
/// library already, and a cover in them would only be read for nothing.
fn prepare(
    mut reader: Box<dyn ReadSeek>,
    len: Option<u64>,
) -> Result<(Box<dyn ReadSeek>, Option<u64>), String> {
    let skip = id3_length(&mut reader)
        .filter(|n| len.is_none_or(|len| *n < len))
        .unwrap_or(0);
    reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let (mut reader, len): (Box<dyn ReadSeek>, _) = if skip > 0 {
        let tail = Tail::new(reader, skip).map_err(|e| e.to_string())?;
        (Box::new(tail), len.map(|l| l - skip))
    } else {
        (reader, len)
    };
    if !is_sound(&mut reader, len) {
        return Err(DAMAGED.into());
    }
    reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    Ok((reader, len))
}

/// Length of the ID3v2 tag at the start, if there is one.
fn id3_length(reader: &mut impl Read) -> Option<u64> {
    let mut head = [0u8; 10];
    reader.read_exact(&mut head).ok()?;
    if &head[..3] != b"ID3" || head[6..].iter().any(|b| b & 0x80 != 0) {
        return None;
    }
    let size = head[6..].iter().fold(0u64, |n, b| n << 7 | u64::from(*b));
    let footer = if head[5] & 0x10 != 0 { 10 } else { 0 };
    Some(10 + size + footer)
}

/// A file from some point on.
struct Tail {
    inner: Box<dyn ReadSeek>,
    start: u64,
}

impl Tail {
    fn new(mut inner: Box<dyn ReadSeek>, start: u64) -> io::Result<Self> {
        inner.seek(SeekFrom::Start(start))?;
        Ok(Self { inner, start })
    }
}

impl Read for Tail {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        self.inner.read(out)
    }
}

impl Seek for Tail {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let to = match to {
            SeekFrom::Start(n) => SeekFrom::Start(n.saturating_add(self.start)),
            other => other,
        };
        let at = self.inner.seek(to)?;
        at.checked_sub(self.start)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek before start"))
    }
}

// --- Structure ---------------------------------------------------------------

/// Random access to short pieces of a file.
struct Peek<'a> {
    reader: &'a mut Box<dyn ReadSeek>,
    end: u64,
}

impl Peek<'_> {
    /// `N` bytes at `at`; `None` where the file ends before.
    fn bytes<const N: usize>(&mut self, at: u64) -> Option<[u8; N]> {
        let mut out = [0u8; N];
        self.reader.seek(SeekFrom::Start(at)).ok()?;
        self.reader.read_exact(&mut out).ok()?;
        Some(out)
    }

    fn u32(&mut self, at: u64) -> Option<u64> {
        self.bytes(at).map(|b| u64::from(u32::from_be_bytes(b)))
    }

    fn u64(&mut self, at: u64) -> Option<u64> {
        self.bytes(at).map(u64::from_be_bytes)
    }
}

/// Do the sizes inside the file fit the file? Only formats whose decoder
/// takes them at their word are looked at.
fn is_sound(reader: &mut Box<dyn ReadSeek>, len: Option<u64>) -> bool {
    let mut file = Peek {
        reader,
        end: len.unwrap_or(u64::MAX / 4),
    };
    let Some(head) = file.bytes::<8>(0) else {
        // Too short to judge, and too short to do harm.
        return true;
    };
    match &head {
        [_, _, _, _, b'f', b't', b'y', b'p'] => {
            let end = file.end;
            mp4(&mut file, 0, end, 0)
        }
        [b'c', b'a', b'f', b'f', ..] => caf(&mut file),
        [0x1A, 0x45, 0xDF, 0xA3, ..] => {
            let end = file.end;
            matroska(&mut file, 0, end, 0)
        }
        [b'f', b'L', b'a', b'C', ..] => flac(&mut file),
        _ => true,
    }
}

/// Boxes from `at` to `end`. Inside the movie header every box has to fit
/// its parent, and every table its box.
fn mp4(file: &mut Peek, mut at: u64, end: u64, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    while at + 8 <= end {
        let (Some(short), Some(kind)) = (file.u32(at), file.bytes::<4>(at + 4)) else {
            return true;
        };
        let (head, size) = match short {
            0 => (8, end - at),
            1 => match file.u64(at + 8) {
                Some(size) => (16, size),
                None => return true,
            },
            size => (8, size),
        };
        if size < head {
            return false;
        }
        let body = at + head;
        let next = at.saturating_add(size);
        // The audio itself may be cut short, its description may not.
        if next > end {
            return depth == 0 && &kind == b"mdat";
        }
        let inside = next - body;
        // Entries of a table behind version, flags and `before` more bytes.
        let mut table = |before: u64, entry: u64| match file.u32(body + 4 + before) {
            Some(count) => count * entry <= inside.saturating_sub(8 + before),
            None => false,
        };
        let sound = match &kind {
            b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" | b"udta" | b"ilst" | b"mvex"
            | b"moof" | b"traf" => mp4(file, body, next, depth + 1),
            b"meta" => mp4(file, body + 4, next, depth + 1),
            b"stts" | b"ctts" | b"co64" => table(0, 8),
            b"stco" => table(0, 4),
            b"stsc" => table(0, 12),
            b"stsz" => sample_sizes(file, body, inside),
            _ => depth == 0 || inside <= MAX_ELEMENT,
        };
        if !sound {
            return false;
        }
        at = next;
    }
    true
}

/// The table of sample sizes: each is read in one piece later.
fn sample_sizes(file: &mut Peek, body: u64, inside: u64) -> bool {
    let (Some(each), Some(count)) = (file.u32(body + 4), file.u32(body + 8)) else {
        return false;
    };
    if each > 0 {
        return each <= MAX_ELEMENT;
    }
    if count * 4 > inside.saturating_sub(12) || inside > MAX_ELEMENT {
        return false;
    }
    let mut table = vec![0u8; count as usize * 4];
    if file.reader.seek(SeekFrom::Start(body + 12)).is_err()
        || file.reader.read_exact(&mut table).is_err()
    {
        return false;
    }
    let limit = file.end.min(MAX_ELEMENT);
    table
        .as_chunks::<4>()
        .0
        .iter()
        .all(|b| u64::from(u32::from_be_bytes(*b)) <= limit)
}

fn caf(file: &mut Peek) -> bool {
    let mut at = 8;
    while let (Some(kind), Some(size)) = (file.bytes::<4>(at), file.u64(at + 4)) {
        let body = at + 12;
        // Audio up to the end of the file, which is allowed to be cut short.
        if &kind == b"data" && (size == u64::MAX || body.saturating_add(size) >= file.end) {
            return true;
        }
        if size > MAX_ELEMENT && &kind != b"data" {
            return false;
        }
        let Some(next) = body.checked_add(size).filter(|n| *n <= file.end) else {
            return false;
        };
        let sound = match &kind {
            // Bytes per packet; zero when they vary.
            b"desc" => file.u32(body + 16).is_some_and(|bytes| bytes <= 65_536),
            b"pakt" => caf_packets(file, body, size),
            _ => true,
        };
        if !sound {
            return false;
        }
        at = next;
    }
    true
}

/// The packet table: numbers of variable length, a byte or more for each
/// packet. Four bytes make 256 MB, which no packet has.
fn caf_packets(file: &mut Peek, body: u64, size: u64) -> bool {
    if size < 24 || file.u64(body).is_none_or(|packets| packets > size) {
        return false;
    }
    let mut table = vec![0u8; (size - 24) as usize];
    if file.reader.seek(SeekFrom::Start(body + 24)).is_err()
        || file.reader.read_exact(&mut table).is_err()
    {
        return false;
    }
    let mut run = 0;
    table.iter().all(|b| {
        run = if b & 0x80 != 0 { run + 1 } else { 0 };
        run < 4
    })
}

/// Comments and pictures state lengths of their own.
fn flac(file: &mut Peek) -> bool {
    let mut at = 4;
    loop {
        let Some(head) = file.u32(at) else {
            return true;
        };
        let (last, kind, size) = (head >> 31 == 1, head >> 24 & 0x7F, head & 0xFF_FFFF);
        let (body, next) = (at + 4, at + 4 + size);
        let sound = match kind {
            4 => comments(file, body, next),
            6 => picture(file, body, next),
            _ => true,
        };
        if !sound {
            return false;
        }
        if last {
            return true;
        }
        at = next;
    }
}

fn comments(file: &mut Peek, mut at: u64, end: u64) -> bool {
    let mut length = |at: u64| file.bytes(at).map(|b| u64::from(u32::from_le_bytes(b)));
    let Some(vendor) = length(at) else {
        return false;
    };
    at += 4 + vendor;
    let Some(count) = (at + 4 <= end).then(|| length(at)).flatten() else {
        return false;
    };
    at += 4;
    for _ in 0..count {
        let Some(size) = (at + 4 <= end).then(|| length(at)).flatten() else {
            return false;
        };
        at += 4 + size;
    }
    at <= end
}

fn picture(file: &mut Peek, mut at: u64, end: u64) -> bool {
    at += 4;
    // Type of the image, description, and the data behind four more numbers.
    for more in [0, 16, 0] {
        let Some(size) = file.u32(at) else {
            return false;
        };
        at += 4 + size + more;
    }
    at <= end
}

/// A number of variable length and how many bytes it took. The marker bit
/// stays in `id`s and is removed from sizes.
fn vint(file: &mut Peek, at: u64, id: bool) -> Option<(u64, u64, bool)> {
    let first = file.bytes::<1>(at)?[0];
    let length = u64::from(first.leading_zeros()) + 1;
    if length > if id { 4 } else { 8 } {
        return None;
    }
    let mut value = u64::from(first);
    if !id {
        value &= (1 << (8 - length)) - 1;
    }
    for i in 1..length {
        value = value << 8 | u64::from(file.bytes::<1>(at + i)?[0]);
    }
    let unknown = !id && value == (1 << (7 * length)) - 1;
    Some((value, length, unknown))
}

fn matroska(file: &mut Peek, mut at: u64, end: u64, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    while at < end.min(file.end) {
        let Some((id, a, _)) = vint(file, at, true) else {
            return file.bytes::<1>(at).is_none();
        };
        let Some((size, b, unknown)) = vint(file, at + a, false) else {
            return file.bytes::<1>(at + a).is_none();
        };
        let body = at + a + b;
        let next = if unknown { end } else { body + size };
        if depth > 0 && next > end {
            return false;
        }
        let sound = match id {
            // Header, segment, info, tracks and their entries, clusters and
            // groups, cues, tags, attachments, seek table.
            0x1A45DFA3 | 0x18538067 | 0x1549A966 | 0x1654AE6B | 0xAE | 0xE1 | 0x6D80 | 0x6240
            | 0x1F43B675 | 0xA0 | 0x1C53BB6B | 0xBB | 0xB7 | 0x1254C367 | 0x7373 | 0x63C0
            | 0x67C8 | 0x1941A469 | 0x61A7 | 0x114D9B74 | 0x4DBB => {
                matroska(file, body, next, depth + 1)
            }
            // A block, and one in a group.
            0xA3 | 0xA1 => size <= MAX_ELEMENT && !unknown && lacing(file, body, next),
            _ => size <= MAX_ELEMENT && !unknown,
        };
        if !sound {
            return false;
        }
        at = next;
    }
    true
}

/// Several frames in one block: do their sizes add up to no more than it?
fn lacing(file: &mut Peek, at: u64, end: u64) -> bool {
    // Cut short: the block is never read.
    if end > file.end {
        return true;
    }
    let Some((_, track, _)) = vint(file, at, false) else {
        return false;
    };
    let mut at = at + track + 2;
    let Some([flags, more]) = file.bytes::<2>(at) else {
        return true;
    };
    at += 2;
    if flags >> 1 & 3 != 3 || more == 0 {
        return true;
    }
    let Some((mut size, n, _)) = vint(file, at, false) else {
        return false;
    };
    at += n;
    let mut total = size;
    for _ in 1..more {
        let Some((raw, n, _)) = vint(file, at, false) else {
            return false;
        };
        at += n;
        // Stored as the difference to the one before, shifted to be positive.
        let change = raw as i64 - ((1i64 << (7 * n - 1)) - 1);
        let Some(next) = size.checked_add_signed(change) else {
            return false;
        };
        size = next;
        total = total.saturating_add(size);
        if total > end {
            return false;
        }
    }
    at.saturating_add(total) <= end
}

// --- Playing -----------------------------------------------------------------

/// A decoder whose panics end the track instead of the program.
pub struct Careful {
    inner: Decoder<Box<dyn ReadSeek>>,
    channels: ChannelCount,
    rate: SampleRate,
    broken: bool,
}

impl Careful {
    fn run<T>(&mut self, work: impl FnOnce(&mut Decoder<Box<dyn ReadSeek>>) -> T) -> Option<T> {
        if self.broken {
            return None;
        }
        let inner = &mut self.inner;
        let result = catch_unwind(AssertUnwindSafe(|| work(inner)));
        self.broken = result.is_err();
        result.ok()
    }
}

impl Iterator for Careful {
    type Item = rodio::Sample;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.run(|d| d.next()).flatten()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }
}

impl Source for Careful {
    fn current_span_len(&self) -> Option<usize> {
        if self.broken {
            return Some(0);
        }
        self.inner.current_span_len()
    }

    fn channels(&self) -> ChannelCount {
        if self.broken {
            return self.channels;
        }
        self.inner.channels()
    }

    fn sample_rate(&self) -> SampleRate {
        if self.broken {
            return self.rate;
        }
        self.inner.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        if self.broken {
            return None;
        }
        self.inner.total_duration()
    }

    fn try_seek(&mut self, to: Duration) -> Result<(), SeekError> {
        // A decoder that broke on the way is at its end.
        self.run(|d| d.try_seek(to)).unwrap_or(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn sound(bytes: &[u8]) -> bool {
        let len = bytes.len() as u64;
        let mut reader: Box<dyn ReadSeek> = Box::new(Cursor::new(bytes.to_vec()));
        is_sound(&mut reader, Some(len))
    }

    fn atom(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = (body.len() as u32 + 8).to_be_bytes().to_vec();
        out.extend(kind);
        out.extend(body);
        out
    }

    #[test]
    fn mp4_tables_have_to_fit_their_box() {
        let file = |count: u32| {
            let mut table = vec![0; 4];
            table.extend(count.to_be_bytes());
            table.extend([0; 16]);
            let stbl = atom(b"stbl", &atom(b"stts", &table));
            let moov = atom(b"moov", &atom(b"trak", &stbl));
            [atom(b"ftyp", b"M4A "), moov].concat()
        };
        assert!(sound(&file(2)));
        assert!(!sound(&file(3)));
        assert!(!sound(&file(u32::MAX)));
        // Cut off in the middle of the audio: still worth playing.
        let mut cut = file(2);
        cut.extend([0, 1, 0, 0, b'm', b'd', b'a', b't', 1, 2, 3]);
        assert!(sound(&cut));
    }

    #[test]
    fn caf_chunks_have_to_fit_the_file() {
        let file = |size: i64| {
            let mut out = b"caff\0\x01\0\0".to_vec();
            out.extend(b"info");
            out.extend(size.to_be_bytes());
            out.extend([0; 8]);
            out.extend(b"data");
            out.extend((-1i64).to_be_bytes());
            out
        };
        assert!(sound(&file(8)));
        assert!(!sound(&file(1 << 41)));
        assert!(!sound(&file(-5)));
    }

    #[test]
    fn matroska_laces_have_to_fit_their_block() {
        let file = |first: &[u8]| {
            // Track 1, time 0, EBML lacing, two frames.
            let mut block = vec![0x81, 0, 0, 0x06, 1];
            block.extend(first);
            block.extend([7; 8]);
            let mut cluster = vec![0xA3, 0x80 | block.len() as u8];
            cluster.extend(&block);
            let mut segment = vec![0x1F, 0x43, 0xB6, 0x75, 0x80 | cluster.len() as u8];
            segment.extend(&cluster);
            let mut out = vec![0x1A, 0x45, 0xDF, 0xA3, 0x80];
            out.extend([0x18, 0x53, 0x80, 0x67, 0x80 | segment.len() as u8]);
            out.extend(&segment);
            out
        };
        assert!(sound(&file(&[0x84])));
        assert!(!sound(&file(&[0xC0])));
        assert!(!sound(&file(&[0x01, 9, 9, 9, 9, 9, 9, 9])));
        // A track number that is none.
        let mut odd = file(&[0x84]);
        let at = odd.iter().position(|b| *b == 0xA3).unwrap() + 2;
        odd[at] = 0;
        assert!(!sound(&odd));
    }

    #[test]
    fn flac_comments_have_to_fit_their_block() {
        let file = |size: u32| {
            let mut block = 0u32.to_le_bytes().to_vec();
            block.extend(1u32.to_le_bytes());
            block.extend(size.to_le_bytes());
            block.extend(b"A=B");
            let mut out = b"fLaC".to_vec();
            out.extend((0x8400_0000 | block.len() as u32).to_be_bytes());
            out.extend(block);
            out
        };
        assert!(sound(&file(3)));
        assert!(!sound(&file(4)));
        assert!(!sound(&file(u32::MAX)));
    }

    #[test]
    fn a_leading_id3_tag_is_left_out() {
        let mut bytes = b"ID3\x03\0\0\0\0\0\x04".to_vec();
        bytes.extend([9; 4]);
        bytes.extend(b"music");
        let len = bytes.len() as u64;
        let (mut reader, rest) = prepare(Box::new(Cursor::new(bytes)), Some(len)).unwrap();
        assert_eq!(rest, Some(5));
        let mut text = String::new();
        reader.read_to_string(&mut text).unwrap();
        assert_eq!(text, "music");
        assert_eq!(reader.seek(SeekFrom::End(-2)).unwrap(), 3);
        assert!(reader.seek(SeekFrom::Current(-9)).is_err());
    }

    #[test]
    fn a_panic_becomes_an_error() {
        let result: Result<(), String> = guarded(|| panic!("broken"));
        assert_eq!(result.unwrap_err(), DAMAGED);
    }
}
