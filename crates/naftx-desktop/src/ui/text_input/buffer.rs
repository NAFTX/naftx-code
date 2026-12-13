//! The text being edited, its selection and its undo history. Offsets are in
//! UTF-8 bytes and always fall on character boundaries.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation as _;

/// Undo steps kept per input.
const HISTORY: usize = 200;

#[derive(Clone)]
struct Snapshot {
    text: String,
    selection: Range<usize>,
    reversed: bool,
}

#[derive(Default)]
pub struct Buffer {
    text: String,
    selection: Range<usize>,
    /// The cursor is at the start of the selection rather than its end.
    reversed: bool,
    /// Text still being composed by an input method.
    marked: Option<Range<usize>>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// The last edit was typing, which further typing joins in one undo step.
    typing: bool,
}

impl Buffer {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn selection(&self) -> Range<usize> {
        self.selection.clone()
    }

    pub fn is_reversed(&self) -> bool {
        self.reversed
    }

    pub fn marked(&self) -> Option<Range<usize>> {
        self.marked.clone()
    }

    pub fn cursor(&self) -> usize {
        if self.reversed {
            self.selection.start
        } else {
            self.selection.end
        }
    }

    pub fn selected_text(&self) -> &str {
        &self.text[self.selection.clone()]
    }

    /// Replaces all the text, as one undo step, with the cursor at the end.
    pub fn set_text(&mut self, text: String) {
        if text == self.text {
            return;
        }
        self.record(false);
        let end = text.len();
        self.text = text;
        self.marked = None;
        self.set_selection(end..end, false);
    }

    /// Clears the buffer and resets undo/redo history (used when a message is sent).
    pub fn clear_and_reset_history(&mut self) {
        self.text.clear();
        self.selection = 0..0;
        self.reversed = false;
        self.marked = None;
        self.undo.clear();
        self.redo.clear();
        self.typing = false;
    }

    pub fn move_to(&mut self, offset: usize) {
        self.set_selection(offset..offset, false);
    }

    /// Moves the cursor end of the selection, keeping the other end.
    pub fn select_to(&mut self, offset: usize) {
        let anchor = if self.reversed {
            self.selection.end
        } else {
            self.selection.start
        };
        if offset < anchor {
            self.set_selection(offset..anchor, true);
        } else {
            self.set_selection(anchor..offset, false);
        }
    }

    pub fn select_all(&mut self) {
        self.set_selection(0..self.text.len(), false);
    }

    pub fn set_selection(&mut self, range: Range<usize>, reversed: bool) {
        let start = self.clamp(range.start);
        let end = self.clamp(range.end).max(start);
        self.selection = start..end;
        self.reversed = reversed;
        self.typing = false;
    }

    /// Replaces `range`, else the text being composed, else the selection,
    /// and ends any composition.
    pub fn replace(&mut self, range: Option<Range<usize>>, new_text: &str) {
        let range = self.target(range);
        if self.marked.is_none() {
            let typing =
                range.is_empty() && !new_text.is_empty() && !new_text.contains(char::is_whitespace);
            self.record(typing);
        }
        self.splice(range.clone(), new_text);
        let end = range.start + new_text.len();
        self.selection = end..end;
        self.reversed = false;
        self.marked = None;
    }

    /// Inserts pasted text as its own undo step, never merging with adjacent
    /// typing.
    pub fn paste(&mut self, new_text: &str) {
        self.snap_selection_to_graphemes();
        let range = self.target(None);
        if self.marked.is_none() {
            self.record(false);
        }
        self.splice(range.clone(), new_text);
        let end = range.start + new_text.len();
        self.selection = end..end;
        self.reversed = false;
        self.marked = None;
        self.typing = false;
    }

    /// Snaps the current selection or caret to grapheme cluster boundaries so
    /// user edits never split a combining sequence.
    pub fn snap_selection_to_graphemes(&mut self) {
        if self.selection.is_empty() {
            let end = self.grapheme_end(self.selection.start);
            self.selection = end..end;
        } else {
            let start = self.grapheme_start(self.selection.start);
            let end = self.grapheme_end(self.selection.end);
            self.selection = start..end;
        }
    }

    /// The start of the grapheme cluster containing `offset`, or `offset` if
    /// it is already on a grapheme boundary.
    pub fn grapheme_start(&self, offset: usize) -> usize {
        let offset = self.clamp(offset);
        if offset == 0 || offset == self.text.len() {
            return offset;
        }
        for (index, grapheme) in self.text.grapheme_indices(true) {
            if offset == index {
                return offset;
            }
            if offset < index + grapheme.len() {
                return index;
            }
        }
        self.text.len()
    }

    /// The end of the grapheme cluster containing `offset`, or `offset` if
    /// it is already on a grapheme boundary.
    pub fn grapheme_end(&self, offset: usize) -> usize {
        let offset = self.clamp(offset);
        if offset == 0 || offset == self.text.len() {
            return offset;
        }
        for (index, grapheme) in self.text.grapheme_indices(true) {
            if offset == index {
                return offset;
            }
            let end = index + grapheme.len();
            if offset < end {
                return end;
            }
        }
        self.text.len()
    }

    /// Replaces text as [`replace`](Self::replace) does, but keeps the new text
    /// marked as being composed. `selected` is in UTF-16 units of `new_text`.
    pub fn replace_and_mark(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
        selected: Option<Range<usize>>,
    ) {
        let range = self.target(range);
        if self.marked.is_none() {
            self.record(false);
        }
        self.splice(range.clone(), new_text);
        let start = range.start;
        self.marked = (!new_text.is_empty()).then(|| start..start + new_text.len());
        self.selection = match selected {
            Some(selected) => {
                start + byte_offset(new_text, selected.start)
                    ..start
                        + byte_offset(new_text, selected.end)
                            .max(byte_offset(new_text, selected.start))
            }
            None => start + new_text.len()..start + new_text.len(),
        };
        self.reversed = false;
        self.typing = false;
    }

    pub fn unmark(&mut self) {
        self.marked = None;
    }

    /// Returns whether there was anything to undo.
    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.undo.pop() else {
            return false;
        };
        let current = self.restore(previous);
        self.redo.push(current);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else {
            return false;
        };
        let current = self.restore(next);
        self.undo.push(current);
        true
    }

    pub fn previous_boundary(&self, offset: usize) -> usize {
        self.text
            .grapheme_indices(true)
            .rev()
            .find_map(|(index, _)| (index < offset).then_some(index))
            .unwrap_or(0)
    }

    pub fn next_boundary(&self, offset: usize) -> usize {
        self.text
            .grapheme_indices(true)
            .find_map(|(index, _)| (index > offset).then_some(index))
            .unwrap_or(self.text.len())
    }

    /// The start of the line `offset` is on.
    pub fn line_start(&self, offset: usize) -> usize {
        self.text[..offset].rfind('\n').map_or(0, |index| index + 1)
    }

    /// The end of the line `offset` is on, before its newline.
    pub fn line_end(&self, offset: usize) -> usize {
        self.text[offset..]
            .find('\n')
            .map_or(self.text.len(), |index| offset + index)
    }

    pub fn utf8_to_utf16(&self, offset: usize) -> usize {
        let offset = self.clamp(offset);
        self.text[..offset].encode_utf16().count()
    }

    /// Converts a UTF-8 byte offset to UTF-16 code units, returning `None` if
    /// `offset` is out of range or not on a character boundary.
    pub fn checked_utf8_to_utf16(&self, offset: usize) -> Option<usize> {
        self.text
            .get(..offset)
            .map(|prefix| prefix.encode_utf16().count())
    }

    pub fn utf16_to_utf8(&self, offset: usize) -> usize {
        byte_offset(&self.text, offset)
    }

    pub fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.utf8_to_utf16(range.start)..self.utf8_to_utf16(range.end)
    }

    pub fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.utf16_to_utf8(range.start)..self.utf16_to_utf8(range.end)
    }

    fn target(&self, range: Option<Range<usize>>) -> Range<usize> {
        range
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selection.clone())
    }

    fn splice(&mut self, range: Range<usize>, new_text: &str) {
        self.text.replace_range(range, new_text);
    }

    /// Saves the current state as an undo step, unless this is more typing.
    fn record(&mut self, typing: bool) {
        if !(typing && self.typing) {
            self.undo.push(Snapshot {
                text: self.text.clone(),
                selection: self.selection.clone(),
                reversed: self.reversed,
            });
            if self.undo.len() > HISTORY {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.typing = typing;
    }

    fn restore(&mut self, snapshot: Snapshot) -> Snapshot {
        let current = Snapshot {
            text: std::mem::replace(&mut self.text, snapshot.text),
            selection: self.selection.clone(),
            reversed: self.reversed,
        };
        self.marked = None;
        self.set_selection(snapshot.selection, snapshot.reversed);
        current
    }

    fn clamp(&self, offset: usize) -> usize {
        let mut offset = offset.min(self.text.len());
        while !self.text.is_char_boundary(offset) {
            offset -= 1;
        }
        offset
    }
}

/// The byte offset of the UTF-16 offset `utf16` in `text`, clamped to its end.
fn byte_offset(text: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (index, ch) in text.char_indices() {
        if units >= utf16 {
            return index;
        }
        units += ch.len_utf16();
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(text: &str) -> Buffer {
        let mut buffer = Buffer::default();
        for ch in text.chars() {
            buffer.replace(None, ch.encode_utf8(&mut [0; 4]));
        }
        buffer
    }

    #[test]
    fn typing_is_undone_a_word_at_a_time() {
        let mut buffer = typed("hello world");
        assert!(buffer.undo());
        assert_eq!(buffer.text(), "hello ");
        assert!(buffer.undo());
        assert_eq!(buffer.text(), "hello");
        assert!(buffer.redo());
        assert_eq!(buffer.text(), "hello ");
        assert!(buffer.undo() && buffer.undo());
        assert_eq!(buffer.text(), "");
        assert!(!buffer.undo());
    }

    #[test]
    fn moving_the_cursor_starts_a_new_undo_step() {
        let mut buffer = typed("ab");
        buffer.move_to(1);
        buffer.replace(None, "x");
        assert_eq!(buffer.text(), "axb");
        buffer.undo();
        assert_eq!(buffer.text(), "ab");
        assert_eq!(buffer.selection(), 1..1);
    }

    #[test]
    fn selections_keep_their_anchor() {
        let mut buffer = typed("abcd");
        buffer.move_to(2);
        buffer.select_to(0);
        assert_eq!((buffer.selection(), buffer.cursor()), (0..2, 0));
        buffer.select_to(4);
        assert_eq!((buffer.selection(), buffer.cursor()), (2..4, 4));
        buffer.replace(None, "");
        assert_eq!(buffer.text(), "ab");
    }

    #[test]
    fn lines_and_utf16_offsets() {
        let buffer = typed("e🙂\nsecond");
        assert_eq!(buffer.line_start(8), 6);
        assert_eq!(buffer.line_end(1), 5);
        assert_eq!(buffer.utf8_to_utf16(5), 3);
        assert_eq!(buffer.utf16_to_utf8(3), 5);
        // Inside the emoji's surrogate pair: the next character boundary.
        assert_eq!(buffer.utf16_to_utf8(2), 5);
        assert_eq!(buffer.previous_boundary(5), 1);
    }

    #[test]
    fn composition_is_one_undo_step() {
        let mut buffer = typed("a");
        buffer.replace_and_mark(None, "k", None);
        buffer.replace_and_mark(None, "か", Some(1..1));
        assert_eq!(buffer.marked(), Some(1..4));
        buffer.replace(None, "漢");
        assert_eq!((buffer.text(), buffer.marked()), ("a漢", None));
        buffer.undo();
        assert_eq!(buffer.text(), "a");
    }

    #[test]
    fn checked_utf8_to_utf16_rejects_invalid_offsets() {
        let buffer = typed("e🙂");
        assert_eq!(buffer.checked_utf8_to_utf16(0), Some(0));
        assert_eq!(buffer.checked_utf8_to_utf16(1), Some(1));
        assert_eq!(buffer.checked_utf8_to_utf16(5), Some(3));
        // Inside the 4-byte emoji (not a char boundary) and past the end.
        assert_eq!(buffer.checked_utf8_to_utf16(2), None);
        assert_eq!(buffer.checked_utf8_to_utf16(99), None);
    }

    #[test]
    fn paste_is_its_own_undo_step_and_undo_keeps_selection_direction() {
        let mut buffer = typed("hello");
        buffer.paste("world");
        buffer.replace(None, "!");
        assert_eq!(buffer.text(), "helloworld!");
        assert!(buffer.undo());
        assert_eq!(buffer.text(), "helloworld");
        assert!(buffer.undo());
        assert_eq!(buffer.text(), "hello");
        assert!(buffer.undo());
        assert_eq!(buffer.text(), "");

        // Reversed selection direction is preserved across undo/redo.
        let mut buf = typed("abcd");
        buf.move_to(4);
        buf.select_to(1);
        assert!(buf.is_reversed());
        assert_eq!(buf.cursor(), 1);
        buf.replace(None, "");
        assert_eq!(buf.text(), "a");
        assert!(buf.undo());
        assert_eq!(buf.text(), "abcd");
        assert_eq!(buf.selection(), 1..4);
        assert!(buf.is_reversed());
        assert_eq!(buf.cursor(), 1);
    }

    #[test]
    fn clear_and_reset_history_prevents_undo() {
        let mut buffer = typed("sent message");
        buffer.clear_and_reset_history();
        assert_eq!(buffer.text(), "");
        assert!(!buffer.undo());
        assert_eq!(buffer.text(), "");
    }
}
