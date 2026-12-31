//! Single-line input editing for the terminal composer.
//!
//! Bytes are the cursor index, but movement and deletion step by whole `char`
//! boundaries so combining characters never split the buffer. The renderer shows
//! the selected character in reverse video rather than relying on the terminal's
//! own cursor, which keeps the insertion point visible in every host.

#[derive(Clone, Debug, Default)]
pub struct InputBuffer {
    pub text: String,
    pub cursor: usize,
}

impl InputBuffer {
    pub fn insert_char(&mut self, character: char) {
        let mut encoded = [0u8; 4];
        let encoded = character.encode_utf8(&mut encoded);
        self.text.insert_str(self.cursor, encoded);
        self.cursor += encoded.len();
    }

    /// Inserts pasted text on one line: newlines and tabs become spaces so a
    /// pasted block never submits the message or moves the cursor off the row.
    pub fn insert_text(&mut self, value: &str) {
        let sanitized: String = value
            .chars()
            .map(|character| match character {
                '\n' | '\r' | '\t' => ' ',
                other => other,
            })
            .collect();
        if sanitized.is_empty() {
            return;
        }
        self.text.insert_str(self.cursor, &sanitized);
        self.cursor += sanitized.len();
    }

    pub fn backspace(&mut self) {
        let Some(start) = self.previous_boundary() else {
            return;
        };
        self.text.remove(start);
        self.cursor = start;
    }

    pub fn delete(&mut self) {
        if self.cursor >= self.text.len() {
            return;
        }
        self.text.remove(self.cursor);
    }

    pub fn move_left(&mut self) {
        if let Some(start) = self.previous_boundary() {
            self.cursor = start;
        }
    }

    pub fn move_right(&mut self) {
        if self.cursor >= self.text.len() {
            return;
        }
        if let Some(character) = self.text[self.cursor..].chars().next() {
            self.cursor += character.len_utf8();
        }
    }

    pub fn move_home(&mut self) {
        self.cursor = 0;
    }

    pub fn move_end(&mut self) {
        self.cursor = self.text.len();
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
    }

    pub fn take(&mut self) -> String {
        self.cursor = 0;
        std::mem::take(&mut self.text)
    }

    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
    }

    fn previous_boundary(&self) -> Option<usize> {
        if self.cursor == 0 {
            return None;
        }
        self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map(|(index, _)| index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing_steps_over_whole_characters() {
        let mut input = InputBuffer::default();
        input.insert_text("héllo");
        input.move_left();
        input.move_left();
        input.insert_char('X');
        assert_eq!(input.text, "hélXlo");
        input.backspace();
        assert_eq!(input.text, "héllo");
    }

    #[test]
    fn paste_never_contains_a_newline() {
        let mut input = InputBuffer::default();
        input.insert_text("one\ntwo\r\nthree");
        assert_eq!(input.text, "one two  three");
    }
}
