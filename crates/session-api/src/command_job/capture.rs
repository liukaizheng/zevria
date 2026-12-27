use std::collections::VecDeque;
/// Lossy UTF-8 segments with the raw byte count discarded between them.
/// Keeping capture gaps structured lets the model renderer account for all elision.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamText {
    pub head: String,
    pub discarded: usize,
    pub tail: String,
}
impl StreamText {
    pub fn is_empty(&self) -> bool {
        self.head.is_empty() && self.discarded == 0 && self.tail.is_empty()
    }
}

/// Head/tail retention with absolute offsets, independent frontend/model readers.
#[derive(Debug, Clone)]
pub struct StreamBuffer {
    pub(super) head: Vec<u8>,
    pub(super) tail: VecDeque<u8>,
    pub(super) limit: usize,
    pub(super) total: usize,
    pub(super) cursor: usize,
}
impl StreamBuffer {
    pub fn new(limit: usize) -> Self {
        Self {
            head: Vec::new(),
            tail: VecDeque::new(),
            limit,
            total: 0,
            cursor: 0,
        }
    }
    pub fn append(&mut self, mut bytes: &[u8]) {
        self.total = self.total.saturating_add(bytes.len());
        let take = (self.limit / 2 - self.head.len()).min(bytes.len());
        self.head.extend_from_slice(&bytes[..take]);
        bytes = &bytes[take..];
        let tail_limit = self.limit - self.limit / 2;
        if tail_limit == 0 {
            return;
        }
        if bytes.len() >= tail_limit {
            self.tail.clear();
            self.tail.extend(&bytes[bytes.len() - tail_limit..]);
        } else {
            let overflow = (self.tail.len() + bytes.len()).saturating_sub(tail_limit);
            self.tail.drain(..overflow);
            self.tail.extend(bytes);
        }
    }
    #[cfg(test)]
    pub(super) fn stored(&self) -> usize {
        self.head.len() + self.tail.len()
    }
    pub fn total_bytes(&self) -> usize {
        self.total
    }
    pub fn unread_len(&self) -> usize {
        self.total.saturating_sub(self.cursor)
    }
    pub fn retained(&self) -> StreamText {
        let retained = self.head.len() + self.tail.len();
        if self.total > retained {
            return StreamText {
                head: String::from_utf8_lossy(&self.head).into_owned(),
                discarded: self.total - retained,
                tail: String::from_utf8_lossy(&self.tail.iter().copied().collect::<Vec<_>>())
                    .into_owned(),
            };
        }
        // Without a gap, decode together so a retention boundary cannot split UTF-8.
        let bytes: Vec<_> = self.head.iter().chain(self.tail.iter()).copied().collect();
        StreamText {
            head: String::from_utf8_lossy(&bytes).into_owned(),
            ..StreamText::default()
        }
    }
    pub fn peek_unread(&self, running: bool) -> StreamText {
        self.unread_from(running).0
    }
    pub fn consume_all(&mut self) {
        self.cursor = self.total;
    }
    pub fn take_unread(&mut self, running: bool) -> StreamText {
        let (text, cursor) = self.unread_from(running);
        self.cursor = cursor;
        text
    }
    fn unread_from(&self, running: bool) -> (StreamText, usize) {
        let tail_start = self.total - self.tail.len();
        let mut bytes = Vec::new();
        if self.cursor < self.head.len() {
            bytes.extend_from_slice(&self.head[self.cursor..]);
        }
        let gap_start = self.cursor.max(self.head.len());
        if tail_start > gap_start {
            // Decode segments independently at a discarded gap, as in retained output.
            let head = String::from_utf8_lossy(&bytes).into_owned();
            bytes = self.tail.iter().copied().collect();
            let end = utf8_end(&bytes, running);
            return (
                StreamText {
                    head,
                    discarded: tail_start - gap_start,
                    tail: String::from_utf8_lossy(&bytes[..end]).into_owned(),
                },
                tail_start + end,
            );
        }
        bytes.extend(
            self.tail
                .iter()
                .skip(self.cursor.saturating_sub(tail_start))
                .copied(),
        );
        let start = self.cursor;
        let end = utf8_end(&bytes, running);
        (
            StreamText {
                head: String::from_utf8_lossy(&bytes[..end]).into_owned(),
                ..StreamText::default()
            },
            start + end,
        )
    }
    pub fn tail_preview(&self, max: usize) -> String {
        let retained = self.head.len() + self.tail.len();
        let bytes: Vec<u8> = if self.total > retained {
            self.tail
                .iter()
                .skip(self.tail.len().saturating_sub(max))
                .copied()
                .collect()
        } else {
            self.head
                .iter()
                .chain(self.tail.iter())
                .skip(retained.saturating_sub(max))
                .copied()
                .collect()
        };
        let mut start = 0;
        while start < bytes.len() && bytes[start] & 0xc0 == 0x80 {
            start += 1;
        }
        let text = String::from_utf8_lossy(&bytes[start..]);
        let mut start = text.len().saturating_sub(max);
        while !text.is_char_boundary(start) {
            start += 1;
        }
        text[start..].to_owned()
    }
}
pub(super) fn utf8_end(bytes: &[u8], running: bool) -> usize {
    if running {
        let mut offset = 0;
        while offset < bytes.len() {
            match std::str::from_utf8(&bytes[offset..]) {
                Ok(_) => break,
                Err(e) if e.error_len().is_none() => return offset + e.valid_up_to(),
                Err(e) => offset += e.valid_up_to() + e.error_len().unwrap(),
            }
        }
    }
    bytes.len()
}

#[derive(Debug, Clone, Copy)]
pub enum CommandStream {
    Stdout,
    Stderr,
}
