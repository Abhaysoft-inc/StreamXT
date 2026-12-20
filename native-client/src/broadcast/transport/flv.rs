//! Splits FFmpeg's FLV output into tags, so the sender knows where frames and keyframes are
//! and can drop whole frames under congestion instead of corrupting the byte stream.

use anyhow::{Result, bail};
use bytes::{Buf, Bytes, BytesMut};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TagKind {
    Audio { config: bool },
    Video { keyframe: bool, config: bool },
    Script,
}

#[derive(Clone, Debug)]
pub struct Tag {
    pub kind: TagKind,
    /// Milliseconds.
    pub ts: u32,
    /// The whole tag: 11-byte header, body, and the trailing 4-byte PreviousTagSize, so tags
    /// can be dropped or re-sent individually and the stream stays valid.
    pub bytes: Bytes,
}

impl Tag {
    /// Sequence headers and metadata: a decoder needs these before anything else.
    pub fn is_config(&self) -> bool {
        matches!(self.kind, TagKind::Script | TagKind::Audio { config: true } | TagKind::Video { config: true, .. })
    }

    pub fn is_keyframe(&self) -> bool {
        matches!(self.kind, TagKind::Video { keyframe: true, config: false })
    }

    /// An inter frame: only decodable if every frame since the last keyframe arrived.
    pub fn is_droppable_video(&self) -> bool {
        matches!(self.kind, TagKind::Video { keyframe: false, config: false })
    }
}

pub enum Item {
    /// FLV file header + PreviousTagSize0.
    Header(Bytes),
    Tag(Tag),
}

#[derive(Default)]
pub struct Parser {
    buf: BytesMut,
    header_done: bool,
}

const TAG_HEADER: usize = 11;
const PREV_SIZE: usize = 4;

impl Parser {
    pub fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }

    pub fn next(&mut self) -> Result<Option<Item>> {
        if !self.header_done {
            if self.buf.len() < 9 {
                return Ok(None);
            }
            if &self.buf[..3] != b"FLV" {
                bail!("encoder output is not FLV");
            }
            let header_len = u32::from_be_bytes([self.buf[5], self.buf[6], self.buf[7], self.buf[8]]) as usize;
            let total = header_len + PREV_SIZE;
            if self.buf.len() < total {
                return Ok(None);
            }
            self.header_done = true;
            return Ok(Some(Item::Header(self.buf.split_to(total).freeze())));
        }

        if self.buf.len() < TAG_HEADER {
            return Ok(None);
        }
        let tag_type = self.buf[0] & 0x1f;
        let data_size = ((self.buf[1] as usize) << 16) | ((self.buf[2] as usize) << 8) | self.buf[3] as usize;
        let ts = ((self.buf[7] as u32) << 24)
            | ((self.buf[4] as u32) << 16)
            | ((self.buf[5] as u32) << 8)
            | self.buf[6] as u32;
        let total = TAG_HEADER + data_size + PREV_SIZE;
        if self.buf.len() < total {
            return Ok(None);
        }

        let body = &self.buf[TAG_HEADER..TAG_HEADER + data_size];
        let kind = match tag_type {
            8 => TagKind::Audio {
                // AAC (format 10) with AACPacketType 0 is the AudioSpecificConfig.
                config: body.len() >= 2 && body[0] >> 4 == 10 && body[1] == 0,
            },
            9 => {
                let frame_type = body.first().map(|b| b >> 4).unwrap_or(0);
                let codec = body.first().map(|b| b & 0x0f).unwrap_or(0);
                TagKind::Video {
                    keyframe: frame_type == 1,
                    // AVC (codec 7) with AVCPacketType 0 is the SPS/PPS record.
                    config: codec == 7 && body.get(1) == Some(&0),
                }
            }
            18 => TagKind::Script,
            other => {
                // Unknown tag type: pass it through untouched as script data.
                let _ = other;
                TagKind::Script
            }
        };
        let bytes = self.buf.split_to(total).freeze();
        Ok(Some(Item::Tag(Tag { kind, ts, bytes })))
    }

    /// Bytes buffered but not yet parsed.
    pub fn pending(&self) -> usize {
        self.buf.remaining()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn tag_bytes(tag_type: u8, ts: u32, body: &[u8]) -> Vec<u8> {
        let mut v = vec![tag_type];
        let n = body.len() as u32;
        v.extend_from_slice(&n.to_be_bytes()[1..]);
        v.extend_from_slice(&ts.to_be_bytes()[1..]);
        v.push((ts >> 24) as u8);
        v.extend_from_slice(&[0, 0, 0]);
        v.extend_from_slice(body);
        v.extend_from_slice(&(11 + n).to_be_bytes());
        v
    }

    #[test]
    fn parses_header_and_tags_across_split_reads() {
        let mut stream = b"FLV\x01\x05\x00\x00\x00\x09\x00\x00\x00\x00".to_vec();
        stream.extend(tag_bytes(9, 0, &[0x17, 0x00, 0, 0, 0])); // AVC seq header
        stream.extend(tag_bytes(8, 0, &[0xAF, 0x00, 0x12, 0x10])); // AAC config
        stream.extend(tag_bytes(9, 33, &[0x17, 0x01, 0, 0, 0, 1, 2])); // keyframe
        stream.extend(tag_bytes(9, 0x0100_0042, &[0x27, 0x01, 0, 0, 0, 9])); // inter, ts > 24 bits

        let mut p = Parser::default();
        let mut items = Vec::new();
        for byte in stream.chunks(3) {
            p.push(byte);
            while let Some(item) = p.next().unwrap() {
                items.push(item);
            }
        }
        assert_eq!(items.len(), 5);
        assert!(matches!(items[0], Item::Header(ref h) if h.len() == 13));
        let tags: Vec<&Tag> = items[1..]
            .iter()
            .map(|i| match i {
                Item::Tag(t) => t,
                _ => panic!(),
            })
            .collect();
        assert!(tags[0].is_config() && matches!(tags[0].kind, TagKind::Video { .. }));
        assert!(tags[1].is_config() && matches!(tags[1].kind, TagKind::Audio { .. }));
        assert!(tags[2].is_keyframe() && tags[2].ts == 33);
        assert!(tags[3].is_droppable_video() && tags[3].ts == 0x0100_0042);
        assert_eq!(p.pending(), 0);
    }

    #[test]
    fn rejects_non_flv() {
        let mut p = Parser::default();
        p.push(b"RIFF....WAVE");
        assert!(p.next().is_err());
    }
}
