//! Real GPUI Text Input Entity (`AliasEditor`) implementing `EntityInputHandler` (P1-16).
//! Supports Windows Chinese IME composition + candidate window positioning (`bounds_for_range`),
//! caret movement, Shift selection, Ctrl+A/C/X/V clipboard, Ctrl+Z/Y undo/redo,
//! UTF-16 <-> UTF-8 safe indexing, and Unicode character boundary editing.

use std::ops::Range;

use gpui::{
    BorderStyle, Bounds, ClipboardItem, Context, Corners, Edges, ElementInputHandler,
    EntityInputHandler, FocusHandle, Font, FontFeatures, FontStyle, FontWeight, Hsla,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement, Pixels, Point,
    Render, ShapedLine, SharedString, Styled, TextRun, UTF16Selection, Window, canvas, div, point,
    px, quad, size,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::prefs::MAX_ALIAS_GRAPHEMES;
const MAX_UNDO_DEPTH: usize = 32;

/// The production text/IME state is independent of native window handles.
struct EditBuffer {
    text: String,
    /// Byte range selection (`start..end` in UTF-8 bytes; caret sits at `cursor`).
    selected_range: Range<usize>,
    /// Active IME composition range in UTF-8 bytes.
    marked_range: Option<Range<usize>>,
    /// Restore the text, selected range and original caret direction on cancellation.
    pre_mark_snapshot: Option<(String, Range<usize>, bool)>,
    selection_reversed: bool,
    undo_stack: Vec<(String, Range<usize>)>,
    redo_stack: Vec<(String, Range<usize>)>,
}

pub struct AliasEditor {
    pub focus_handle: FocusHandle,
    buffer: EditBuffer,
    last_bounds: Option<Bounds<Pixels>>,
    last_layout: Option<ShapedLine>,
    pub ink_color: Hsla,
    pub muted_color: Hsla,
    pub accent_color: Hsla,
    pub card_bg: Hsla,
    pub pending_submit: bool,
    pub pending_cancel: bool,
}

impl EditBuffer {
    fn new(initial: String) -> Self {
        let end = initial.len();
        Self {
            text: initial,
            selected_range: end..end,
            marked_range: None,
            pre_mark_snapshot: None,
            selection_reversed: false,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    fn cancel_composition(&mut self) -> bool {
        let Some((text, selection, reversed)) = self.pre_mark_snapshot.take() else {
            return false;
        };
        self.marked_range = None;
        self.text = text;
        self.selected_range = selection;
        self.selection_reversed = reversed;
        true
    }

    fn push_undo(&mut self) {
        if self.undo_stack.len() >= MAX_UNDO_DEPTH {
            self.undo_stack.remove(0);
        }
        self.undo_stack
            .push((self.text.clone(), self.selected_range.clone()));
        self.redo_stack.clear();
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn offset_from_utf16(&self, utf16_off: usize) -> usize {
        let mut utf8 = 0usize;
        let mut utf16 = 0usize;
        for ch in self.text.chars() {
            if utf16 >= utf16_off {
                break;
            }
            utf16 += ch.len_utf16();
            utf8 += ch.len_utf8();
        }
        utf8.min(self.text.len())
    }

    fn offset_to_utf16(&self, utf8_off: usize) -> usize {
        let clamped = self.clamp_char_boundary(utf8_off);
        self.text[..clamped].encode_utf16().count()
    }

    fn range_from_utf16(&self, range_utf16: Range<usize>) -> Range<usize> {
        let start = self.offset_from_utf16(range_utf16.start);
        start..self.offset_from_utf16(range_utf16.end).max(start)
    }

    fn range_to_utf16(&self, range_utf8: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range_utf8.start)..self.offset_to_utf16(range_utf8.end)
    }

    fn clamp_char_boundary(&self, idx: usize) -> usize {
        let mut i = idx.min(self.text.len());
        while i > 0 && !self.text.is_char_boundary(i) {
            i -= 1;
        }
        i
    }

    fn prev_char_boundary(&self, idx: usize) -> usize {
        prev_grapheme_boundary(&self.text, idx)
    }

    fn next_char_boundary(&self, idx: usize) -> usize {
        next_grapheme_boundary(&self.text, idx)
    }

    fn enforce_char_limit(s: &str) -> String {
        let cleaned: String = s.chars().filter(|c| !c.is_control()).collect();
        cleaned.graphemes(true).take(MAX_ALIAS_GRAPHEMES).collect()
    }

    fn replace_utf8_range(&mut self, range: Range<usize>, raw_insert: &str) {
        self.replace_utf8_range_with_limit(range, raw_insert, true);
    }

    fn replace_utf8_range_with_limit(
        &mut self,
        range: Range<usize>,
        raw_insert: &str,
        enforce_limit: bool,
    ) {
        let start = self.clamp_char_boundary(range.start);
        let end = self.clamp_char_boundary(range.end).max(start);
        let clean_insert: String = raw_insert.chars().filter(|c| !c.is_control()).collect();

        let insert_final: String = if enforce_limit {
            let existing_graphemes = self.text[..start].graphemes(true).count()
                + self.text[end..].graphemes(true).count();
            let allowed = MAX_ALIAS_GRAPHEMES.saturating_sub(existing_graphemes);
            clean_insert.graphemes(true).take(allowed).collect()
        } else {
            // Uncommitted IME preedit (Pinyin) may temporarily exceed 36 graphemes before selection!
            clean_insert
                .graphemes(true)
                .take(MAX_ALIAS_GRAPHEMES * 3)
                .collect()
        };

        let mut next = String::with_capacity(self.text.len() + insert_final.len());
        next.push_str(&self.text[..start]);
        next.push_str(&insert_final);
        next.push_str(&self.text[end..]);
        let caret = start + insert_final.len();

        self.text = if enforce_limit {
            Self::enforce_char_limit(&next)
        } else {
            next
        };
        let safe_caret = self.clamp_char_boundary(caret);
        self.selected_range = safe_caret..safe_caret;
        self.selection_reversed = false;
    }

    fn move_cursor(&mut self, target: usize, extend: bool) {
        let target = self.clamp_char_boundary(target);
        if extend {
            let anchor = if self.selection_reversed {
                self.selected_range.end
            } else {
                self.selected_range.start
            };
            if target < anchor {
                self.selected_range = target..anchor;
                self.selection_reversed = true;
            } else {
                self.selected_range = anchor..target;
                self.selection_reversed = false;
            }
        } else {
            self.selected_range = target..target;
            self.selection_reversed = false;
        }
    }

    fn unmark(&mut self) {
        self.marked_range = None;
        self.pre_mark_snapshot = None;
        self.text = Self::enforce_char_limit(&self.text);
        let safe_start = self.clamp_char_boundary(self.selected_range.start);
        let safe_end = self
            .clamp_char_boundary(self.selected_range.end)
            .max(safe_start);
        self.selected_range = safe_start..safe_end;
    }

    fn commit(&mut self, range_utf16: Option<Range<usize>>, new_text: &str) {
        // GPUI on Windows reports a cancelled composition as an empty,
        // implicit replacement. A second such message after Escape is a no-op.
        // Keep explicit range deletion working outside a composition.
        if new_text.is_empty() && (range_utf16.is_none() || self.marked_range.is_some()) {
            self.cancel_composition();
            return;
        }
        if let Some((prev_text, prev_sel, _)) = self.pre_mark_snapshot.take() {
            if self.undo_stack.len() >= MAX_UNDO_DEPTH {
                self.undo_stack.remove(0);
            }
            self.undo_stack.push((prev_text, prev_sel));
            self.redo_stack.clear();
        } else {
            self.push_undo();
        }
        let range = range_utf16
            .map(|r| self.range_from_utf16(r))
            .or_else(|| self.marked_range.take())
            .unwrap_or_else(|| self.selected_range.clone());
        self.marked_range = None;
        self.replace_utf8_range(range, new_text);
    }

    fn preedit(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
    ) {
        // Empty GCS_COMPSTR is cancellation, not deletion of the selection.
        if new_text.is_empty() {
            self.cancel_composition();
            return;
        }
        if self.marked_range.is_none() && self.pre_mark_snapshot.is_none() {
            self.pre_mark_snapshot = Some((
                self.text.clone(),
                self.selected_range.clone(),
                self.selection_reversed,
            ));
        }
        let range = range_utf16
            .map(|r| self.range_from_utf16(r))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());
        let start = self.clamp_char_boundary(range.start);
        self.replace_utf8_range_with_limit(range, new_text, false);
        let inserted_end = self.selected_range.end;
        if inserted_end > start {
            self.marked_range = Some(start..inserted_end);
        } else {
            self.cancel_composition();
            return;
        }
        if let Some(sel_u16) = new_selected_range_utf16 {
            let base_u16 = self.offset_to_utf16(start);
            let max_u16 = self.offset_to_utf16(inserted_end);
            let s0 = base_u16.saturating_add(sel_u16.start).min(max_u16);
            let s1 = base_u16.saturating_add(sel_u16.end).min(max_u16).max(s0);
            self.selected_range = self.range_from_utf16(s0..s1);
        }
    }
}

impl AliasEditor {
    pub fn new(initial: String, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            buffer: EditBuffer::new(initial),
            last_bounds: None,
            last_layout: None,
            ink_color: gpui::white(),
            muted_color: gpui::white().opacity(0.6),
            accent_color: gpui::rgb(0x2BE4B8).into(),
            card_bg: gpui::black().opacity(0.4),
            pending_submit: false,
            pending_cancel: false,
        }
    }

    pub fn text(&self) -> &str {
        &self.buffer.text
    }

    pub fn reset(&mut self, initial: String, cx: &mut Context<Self>) {
        self.buffer = EditBuffer::new(initial);
        self.pending_submit = false;
        self.pending_cancel = false;
        cx.notify();
    }

    pub fn set_palette(&mut self, ink: Hsla, muted: Hsla, accent: Hsla, card_bg: Hsla) {
        self.ink_color = ink;
        self.muted_color = muted;
        self.accent_color = accent;
        self.card_bg = card_bg;
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let ctrl = ev.keystroke.modifiers.control;
        let shift = ev.keystroke.modifiers.shift;
        match ev.keystroke.key.as_str() {
            "enter" if self.buffer.marked_range.is_none() => {
                self.pending_submit = true;
                cx.notify();
            }
            "escape" => {
                if !self.buffer.cancel_composition() {
                    self.pending_cancel = true;
                }
                cx.notify();
            }
            "backspace" if self.buffer.marked_range.is_none() => {
                self.buffer.push_undo();
                if self.buffer.selected_range.is_empty() {
                    let prev = self
                        .buffer
                        .prev_char_boundary(self.buffer.selected_range.start);
                    self.buffer
                        .replace_utf8_range(prev..self.buffer.selected_range.start, "");
                } else {
                    let r = self.buffer.selected_range.clone();
                    self.buffer.replace_utf8_range(r, "");
                }
                self.buffer.marked_range = None;
                cx.notify();
            }
            "delete" if self.buffer.marked_range.is_none() => {
                self.buffer.push_undo();
                if self.buffer.selected_range.is_empty() {
                    let next = self
                        .buffer
                        .next_char_boundary(self.buffer.selected_range.end);
                    self.buffer
                        .replace_utf8_range(self.buffer.selected_range.end..next, "");
                } else {
                    let r = self.buffer.selected_range.clone();
                    self.buffer.replace_utf8_range(r, "");
                }
                self.buffer.marked_range = None;
                cx.notify();
            }
            "left" if self.buffer.marked_range.is_none() => {
                let cur = self.buffer.cursor_offset();
                let next = if !shift && !self.buffer.selected_range.is_empty() {
                    self.buffer.selected_range.start
                } else {
                    self.buffer.prev_char_boundary(cur)
                };
                self.buffer.move_cursor(next, shift);
                cx.notify();
            }
            "right" if self.buffer.marked_range.is_none() => {
                let cur = self.buffer.cursor_offset();
                let next = if !shift && !self.buffer.selected_range.is_empty() {
                    self.buffer.selected_range.end
                } else {
                    self.buffer.next_char_boundary(cur)
                };
                self.buffer.move_cursor(next, shift);
                cx.notify();
            }
            "home" if self.buffer.marked_range.is_none() => {
                self.buffer.move_cursor(0, shift);
                cx.notify();
            }
            "end" if self.buffer.marked_range.is_none() => {
                self.buffer.move_cursor(self.buffer.text.len(), shift);
                cx.notify();
            }
            "a" if ctrl && self.buffer.marked_range.is_none() => {
                self.buffer.selected_range = 0..self.buffer.text.len();
                self.buffer.selection_reversed = false;
                cx.notify();
            }
            "c" if ctrl => {
                if !self.buffer.selected_range.is_empty() {
                    let slice = self.buffer.text[self.buffer.selected_range.clone()].to_string();
                    cx.write_to_clipboard(ClipboardItem::new_string(slice));
                }
            }
            "x" if ctrl && self.buffer.marked_range.is_none() => {
                if !self.buffer.selected_range.is_empty() {
                    let slice = self.buffer.text[self.buffer.selected_range.clone()].to_string();
                    cx.write_to_clipboard(ClipboardItem::new_string(slice));
                    self.buffer.push_undo();
                    let r = self.buffer.selected_range.clone();
                    self.buffer.replace_utf8_range(r, "");
                    cx.notify();
                }
            }
            "v" if ctrl => {
                if let Some(item) = cx.read_from_clipboard()
                    && let Some(pasted) = item.text()
                {
                    if !pasted.is_empty() {
                        self.buffer.commit(None, &pasted);
                    }
                    cx.notify();
                }
            }
            "z" if ctrl && self.buffer.marked_range.is_none() => {
                if let Some((prev_text, prev_sel)) = self.buffer.undo_stack.pop() {
                    self.buffer
                        .redo_stack
                        .push((self.buffer.text.clone(), self.buffer.selected_range.clone()));
                    self.buffer.text = prev_text;
                    self.buffer.selected_range = prev_sel;
                    self.buffer.marked_range = None;
                    cx.notify();
                }
            }
            "y" if ctrl && self.buffer.marked_range.is_none() => {
                if let Some((next_text, next_sel)) = self.buffer.redo_stack.pop() {
                    self.buffer
                        .undo_stack
                        .push((self.buffer.text.clone(), self.buffer.selected_range.clone()));
                    self.buffer.text = next_text;
                    self.buffer.selected_range = next_sel;
                    self.buffer.marked_range = None;
                    cx.notify();
                }
            }
            _ => {
                let _ = window;
            }
        }
    }
}

impl EntityInputHandler for AliasEditor {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.buffer.range_from_utf16(range_utf16);
        adjusted_range.replace(self.buffer.range_to_utf16(&range));
        Some(self.buffer.text[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.buffer.range_to_utf16(&self.buffer.selected_range),
            reversed: self.buffer.selection_reversed,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.buffer
            .marked_range
            .as_ref()
            .map(|r| self.buffer.range_to_utf16(r))
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.buffer.unmark();
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffer.commit(range_utf16, new_text);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffer
            .preedit(range_utf16, new_text, new_selected_range_utf16);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let b = self.last_bounds.unwrap_or(element_bounds);
        let utf8_range = self.buffer.range_from_utf16(range_utf16);
        let (x_start, x_end) = if let Some(ref line) = self.last_layout {
            (
                f32::from(line.x_for_index(utf8_range.start)),
                f32::from(line.x_for_index(utf8_range.end)),
            )
        } else {
            let est = utf8_range.start as f32 * 7.0;
            (est, est)
        };
        let max_w = (f32::from(b.size.width) - 16.0).max(0.0);
        let sx = x_start.clamp(0.0, max_w);
        let ex = x_end.clamp(sx, max_w);
        Some(Bounds {
            origin: point(px(f32::from(b.origin.x) + 8.0 + sx), b.origin.y),
            size: size(px((ex - sx).max(2.0)), b.size.height),
        })
    }

    fn character_index_for_point(
        &mut self,
        pt: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let b = self.last_bounds?;
        let rel_x = (f32::from(pt.x) - f32::from(b.origin.x) - 8.0).max(0.0);
        let utf8_idx = if let Some(ref line) = self.last_layout {
            let raw = line.closest_index_for_x(px(rel_x));
            snap_to_grapheme_boundary(&self.buffer.text, raw)
        } else {
            self.buffer
                .offset_from_utf16((rel_x / 7.5).round() as usize)
        };
        Some(self.buffer.offset_to_utf16(utf8_idx))
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.buffer.text.encode_utf16().count())
    }
}

fn prev_grapheme_boundary(text: &str, idx: usize) -> usize {
    let mut i = idx.min(text.len());
    while i > 0 && !text.is_char_boundary(i) {
        i -= 1;
    }
    text[..i]
        .grapheme_indices(true)
        .next_back()
        .map(|(b, _)| b)
        .unwrap_or(0)
}

fn next_grapheme_boundary(text: &str, idx: usize) -> usize {
    let mut i = idx.min(text.len());
    while i > 0 && !text.is_char_boundary(i) {
        i -= 1;
    }
    text[i..]
        .graphemes(true)
        .next()
        .map(|g| i + g.len())
        .unwrap_or(text.len())
}

fn snap_to_grapheme_boundary(text: &str, idx: usize) -> usize {
    let clamped = idx.min(text.len());
    if clamped == 0 || clamped == text.len() {
        return clamped;
    }
    for (start, g) in text.grapheme_indices(true) {
        let end = start + g.len();
        if clamped <= start {
            return start;
        }
        if clamped < end {
            return if clamped - start < end - clamped {
                start
            } else {
                end
            };
        }
    }
    text.len()
}

impl Render for AliasEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus_handle.is_focused(window);
        let focus_handle = self.focus_handle.clone();
        let entity = cx.entity().clone();
        let text = self.buffer.text.clone();
        let sel = self.buffer.selected_range.clone();
        let marked = self.buffer.marked_range.clone();
        let accent = self.accent_color;
        let ink = self.ink_color;
        let muted = self.muted_color;

        // N-P1-12: Shape the exact text line with GPUI's DirectWrite text system so caret,
        // selection hit-testing, and Windows IME candidate bounds match CJK/Emoji/mixed fonts!
        self.last_layout = if text.is_empty() {
            None
        } else {
            let run = TextRun {
                len: text.len(),
                font: Font {
                    family: "Segoe UI Variable Text".into(),
                    features: FontFeatures::default(),
                    fallbacks: None,
                    weight: FontWeight::NORMAL,
                    style: FontStyle::Normal,
                },
                color: ink,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            Some(window.text_system().shape_line(
                SharedString::from(text.clone()),
                px(12.0),
                &[run],
                None,
            ))
        };

        let display_content = if text.is_empty() {
            div()
                .text_size(px(12.0))
                .text_color(muted)
                .child("输入别名（支持中文输入法，Enter 保存）")
                .into_any_element()
        } else if let Some(m) = marked {
            // Render exact IME marked_range underline over [m.start..m.end] only!
            let ms = self.buffer.clamp_char_boundary(m.start);
            let me = self.buffer.clamp_char_boundary(m.end).max(ms);
            let pre = text[..ms].to_string();
            let comp = text[ms..me].to_string();
            let post = text[me..].to_string();
            div()
                .flex()
                .flex_row()
                .items_center()
                .text_size(px(12.0))
                .text_color(ink)
                .child(SharedString::from(pre))
                .child(
                    div()
                        .border_b_1()
                        .border_color(accent)
                        .bg(accent.opacity(0.14))
                        .child(SharedString::from(comp)),
                )
                .when(focused, |el| {
                    el.child(div().w(px(1.5)).h(px(14.0)).bg(accent))
                })
                .child(SharedString::from(post))
                .into_any_element()
        } else {
            let s0 = self.buffer.clamp_char_boundary(sel.start);
            let s1 = self.buffer.clamp_char_boundary(sel.end).max(s0);
            let before = text[..s0].to_string();
            let mid = text[s0..s1].to_string();
            let after = text[s1..].to_string();

            div()
                .flex()
                .flex_row()
                .items_center()
                .text_size(px(12.0))
                .text_color(ink)
                .child(SharedString::from(before))
                .child(if !mid.is_empty() {
                    div()
                        .bg(accent.opacity(0.32))
                        .rounded(px(2.0))
                        .child(SharedString::from(mid))
                        .into_any_element()
                } else if focused {
                    div().w(px(1.5)).h(px(14.0)).bg(accent).into_any_element()
                } else {
                    div().into_any_element()
                })
                .child(SharedString::from(after))
                .into_any_element()
        };

        // Transparent canvas registers GPUI's `ElementInputHandler` during paint so Windows IME activates!
        let ime_overlay = canvas(
            |_, _, _| (),
            move |bounds, (), window, cx| {
                entity.update(cx, |ed, _| {
                    ed.last_bounds = Some(bounds);
                });
                window.handle_input(
                    &focus_handle,
                    ElementInputHandler::new(bounds, entity.clone()),
                    cx,
                );
                if focused {
                    window.paint_quad(quad(
                        bounds,
                        Corners::all(px(6.0)),
                        gpui::transparent_black(),
                        Edges::all(px(1.0)),
                        accent,
                        BorderStyle::Solid,
                    ));
                }
            },
        )
        .absolute()
        .inset_0();

        use gpui::prelude::FluentBuilder;
        div()
            .relative()
            .flex_1()
            .min_w(px(0.0))
            .h(px(28.0))
            .px(px(8.0))
            .flex()
            .items_center()
            .rounded(px(6.0))
            .bg(self.card_bg)
            .border_1()
            .border_color(if focused { accent } else { muted.opacity(0.4) })
            .overflow_hidden()
            .cursor_text()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &gpui::MouseDownEvent, window, cx| {
                    window.focus(&this.focus_handle, cx);
                    if let Some(u16_idx) = this.character_index_for_point(ev.position, window, cx) {
                        let b = this.buffer.offset_from_utf16(u16_idx);
                        this.buffer.move_cursor(b, false);
                    }
                    cx.notify();
                }),
            )
            .child(display_content)
            .child(ime_overlay)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn grapheme_boundaries_preserve_zwj_emoji_and_combining_marks() {
        let s = "键盘e\u{0301}👨‍👩‍👧‍👦A";
        let end = s.len();
        let before_a = prev_grapheme_boundary(s, end);
        assert_eq!(&s[before_a..end], "A");
        let before_fam = prev_grapheme_boundary(s, before_a);
        assert_eq!(&s[before_fam..before_a], "👨‍👩‍👧‍👦");
        let before_e_acute = prev_grapheme_boundary(s, before_fam);
        assert_eq!(&s[before_e_acute..before_fam], "e\u{0301}");
        assert_eq!(next_grapheme_boundary(s, before_fam), before_a);
        assert_eq!(snap_to_grapheme_boundary(s, before_fam + 4), before_fam);
    }

    #[test]
    fn ime_cancellation_restores_reversed_selection_for_both_windows_callbacks() {
        let original = "我的鼠标🎮";
        let start = "我的".len();
        let selection = start.."我的鼠标".len();
        for empty_commit in [false, true] {
            let mut editor = EditBuffer::new(original.into());
            editor.selected_range = selection.clone();
            editor.selection_reversed = true;
            editor.preedit(None, "shu", Some(3..3));
            editor.preedit(None, "shubiao", None);
            assert_eq!(editor.text, "我的shubiao🎮");
            if empty_commit {
                editor.commit(None, "");
            } else {
                editor.preedit(None, "", None);
            }
            editor.commit(None, ""); // Late duplicate after cancellation.
            assert_eq!(editor.text, original);
            assert_eq!(editor.selected_range, selection);
            assert_eq!(editor.cursor_offset(), start);
            assert!(editor.marked_range.is_none());
            assert!(editor.undo_stack.is_empty());

            editor.preedit(None, "jianpan", None);
            editor.commit(None, "键盘");
            editor.preedit(None, "", None);
            assert_eq!(editor.text, "我的键盘🎮");
            assert_eq!(
                editor.undo_stack,
                vec![(original.to_owned(), selection.clone())]
            );
            editor.commit(Some(2..4), "");
            assert_eq!(editor.text, "我的🎮");
        }
    }

    proptest! {
        #[test]
        fn prop_ime_preedit_never_truncates_pinyin_and_commit_respects_grapheme_limit(
            prefix_count in 0usize..=36,
            pinyin in "[a-z']{1,24}",
            commit in "[\\u4e00-\\u9fa5A-Za-z0-9]{1,8}",
        ) {
            let base: String = std::iter::repeat_n("鼠", prefix_count).collect();
            let mut editor = EditBuffer::new(base.clone());
            editor.preedit(None, &pinyin, None);
            prop_assert_eq!(&editor.text, &format!("{base}{pinyin}"));
            prop_assert!(editor.cancel_composition());
            prop_assert_eq!(&editor.text, &base);
            editor.preedit(None, &pinyin, None);
            editor.commit(None, &commit);
            let expected = format!("{base}{commit}").graphemes(true).take(MAX_ALIAS_GRAPHEMES).collect::<String>();
            prop_assert_eq!(editor.text, expected);
        }
    }
}
