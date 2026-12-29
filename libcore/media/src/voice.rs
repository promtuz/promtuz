//! A voice message while it is recorded, Opus in Ogg, never on disk.

use anyhow::Result;
use opus::Application;
use opus::Bitrate;
use opus::Channels;
use opus::Encoder;

pub const RATE: u32 = 48_000;
/// 20 ms.
const FRAME: usize = 960;
const FRAMES_A_PAGE: usize = 50;
const BARS: usize = 48;
/// The longest that fits into a message.
pub const MOST_MS: u32 = 120_000;
/// One more page still fits.
/// Same ceiling as an inline image: the frame is what holds it.
pub const VOICE_MAX_BYTES: usize = 256 * 1024;
const MOST_BYTES: usize = VOICE_MAX_BYTES - 8 * 1024;

pub struct Recorder {
    encoder: Encoder,
    skip:    u64,
    ogg:     Vec<u8>,
    pages:   u32,
    /// The packets of the next page.
    page:    Vec<Vec<u8>>,
    frames:  u64,
    samples: u64,
    /// Less than a frame.
    left:    Vec<f32>,
    loud:    Vec<f32>,
    ended:   bool,
}

pub struct Note {
    pub data:     Vec<u8>,
    pub ms:       u32,
    pub waveform: Vec<u8>,
}

impl Recorder {
    pub fn new() -> Result<Self> {
        let mut encoder = Encoder::new(RATE, Channels::Mono, Application::Voip)?;
        encoder.set_bitrate(Bitrate::Bits(16_000))?;
        let skip = encoder.get_lookahead()? as u64;
        let mut this = Self { encoder, skip, ogg: vec![], pages: 0, page: vec![], frames: 0, samples: 0, left: vec![], loud: vec![], ended: false };
        let mut head = b"OpusHead\x01\x01".to_vec();
        head.extend((skip as u16).to_le_bytes());
        head.extend(RATE.to_le_bytes());
        head.extend([0; 3]);
        this.write(2, 0, &[head]);
        this.write(0, 0, &[b"OpusTags\0\0\0\0\0\0\0\0".to_vec()]);
        Ok(this)
    }

    /// One that ended before, with how loud it was.
    pub fn again(data: Vec<u8>, ms: u32, loud: Vec<f32>) -> Result<Self> {
        Ok(Self { ogg: data, samples: ms as u64 * RATE as u64 / 1000, loud, ended: true, ..Self::new()? })
    }

    /// Takes sound at `RATE`, as long as there is room.
    pub fn push(&mut self, sound: &[f32]) -> Result<()> {
        if self.is_full() {
            return Ok(());
        }
        self.samples += sound.len() as u64;
        self.left.extend(sound);
        self.encode()
    }

    fn encode(&mut self) -> Result<()> {
        while self.left.len() >= FRAME {
            let frame: Vec<f32> = self.left.drain(..FRAME).collect();
            self.loud.push(frame.iter().fold(0., |most: f32, it| most.max(it.abs())).min(1.));
            // Only once another follows, because the last page has to say that it is the last.
            if self.page.len() == FRAMES_A_PAGE {
                let page = std::mem::take(&mut self.page);
                self.write(0, self.frames * FRAME as u64, &page);
            }
            self.page.push(self.encoder.encode_vec_float(&frame, 1275)?);
            self.frames += 1;
        }
        Ok(())
    }

    pub fn is_full(&self) -> bool {
        self.ended || self.ms() >= MOST_MS || self.ogg.len() >= MOST_BYTES
    }

    pub fn ms(&self) -> u32 {
        (self.samples * 1000 / RATE as u64) as u32
    }

    /// How loud each 20 ms were, up to 1.
    pub fn loud(&self) -> &[f32] {
        &self.loud
    }

    /// Nothing can be added after this.
    pub fn end(&mut self) -> Result<Note> {
        if !std::mem::replace(&mut self.ended, true) {
            // What the encoder still holds back comes out behind silence.
            let all = self.samples + self.skip;
            self.left.resize((all.next_multiple_of(FRAME as u64) - self.frames * FRAME as u64) as usize, 0.);
            self.encode()?;
            let page = std::mem::take(&mut self.page);
            self.write(4, all, &page);
        }
        let peak = self.loud.iter().fold(0.001, |most: f32, it| most.max(*it));
        let waveform = (0..BARS).map(|i| {
            let from = i * self.loud.len() / BARS;
            let to = ((i + 1) * self.loud.len() / BARS).max(from + 1).min(self.loud.len());
            let most = self.loud.get(from..to).unwrap_or_default().iter().fold(0., |most: f32, it| most.max(*it));
            (most / peak * 255.) as u8
        });
        Ok(Note { data: self.ogg.clone(), ms: self.ms(), waveform: waveform.collect() })
    }

    /// A page of Ogg.
    fn write(&mut self, flags: u8, at: u64, packets: &[Vec<u8>]) {
        let start = self.ogg.len();
        self.ogg.extend(b"OggS\0");
        self.ogg.push(flags);
        self.ogg.extend(at.to_le_bytes());
        self.ogg.extend(1u32.to_le_bytes());
        self.ogg.extend(self.pages.to_le_bytes());
        self.ogg.extend([0; 4]);
        let parts: Vec<u8> = packets.iter().flat_map(|it| std::iter::repeat_n(255, it.len() / 255).chain([(it.len() % 255) as u8])).collect();
        self.ogg.push(parts.len() as u8);
        self.ogg.extend(parts);
        packets.iter().for_each(|it| self.ogg.extend(it));
        let sum = self.ogg[start..].iter().fold(0u32, |sum, byte| {
            (0..8).fold(sum ^ (*byte as u32) << 24, |sum, _| sum << 1 ^ if sum >> 31 == 1 { 0x04c1_1db7 } else { 0 })
        });
        self.ogg[start + 22..start + 26].copy_from_slice(&sum.to_le_bytes());
        self.pages += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_page_is_never_empty() {
        for frames in 49..52 {
            let mut it = Recorder::new().unwrap();
            it.push(&vec![0.1; frames * FRAME - it.skip as usize]).unwrap();
            let data = it.end().unwrap().data;
            let last = data.windows(4).rposition(|it| it == b"OggS").unwrap();
            assert!(data[last + 5] == 4 && data[last + 26] > 0, "{frames}");
        }
    }

    #[test]
    fn a_recording_stops_where_a_message_is_full() {
        let mut it = Recorder::new().unwrap();
        let mut seed = 1u32;
        // Noise is the worst to compress.
        let second: Vec<f32> = (0..RATE).map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed as f32 / u32::MAX as f32 - 0.5
        }).collect();
        for _ in 0..130 {
            it.push(&second).unwrap();
        }
        let note = it.end().unwrap();
        assert!(it.is_full() && note.ms > 60_000 && note.ms <= MOST_MS);
        assert!(note.data.len() <= VOICE_MAX_BYTES);
        assert_eq!((note.waveform.len(), note.waveform.iter().max()), (BARS, Some(&255)));
        // Once more, as after sending failed.
        assert_eq!(it.end().unwrap().data, note.data);
        if let Ok(to) = std::env::var("NOTE_OUT") {
            std::fs::write(to, note.data).unwrap();
        }
    }
}
