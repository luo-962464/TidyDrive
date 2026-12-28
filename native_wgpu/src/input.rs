//! Pure-Rust UTF-8 / Chinese IME-aware text input state helper for `winit` + `wgpu`.
//!
//! Handles caret byte index clamped on UTF-8 char boundaries, Select-All, IME preedit/commit,
//! Backspace/Delete, ArrowLeft/Right, Home/End, and Ctrl+V clipboard paste.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusField {
    CacheSearch,
    SearchQuery,
    ExpRoot,
    DupRef,
    ArchiveDir,
    MigSrc,
    MigDst,
    MigPinName,
    AiPath,
    AiQuestion,
    AiProfileName,
    ApiUrl,
    ApiModel,
    ApiKey,
    AiTimeout,
    SetDefaultDrive,
    SetPrefMig,
    SetLowGb,
    SetBigMb,
    SetDupMb,
    SetPreviewTimeout,
    SetPreviewMax,
    ExclInput,
    RuleName,
    RulePath,
    RuleReason,
    LedgerFilter,
    OrphanLinkSrc,
    RulepackUrl,
    RulepackSha,
}

#[derive(Debug, Clone)]
pub struct TextInputState {
    pub focused: Option<FocusField>,
    pub caret_bytes: usize,
    pub selected_all: bool,
    pub sel_anchor: Option<usize>,
    pub ime_preedit: String,
    pub blink_epoch: std::time::Instant,
    undo_stack: Vec<(FocusField, String)>,
}

impl Default for TextInputState {
    fn default() -> Self {
        Self {
            focused: None,
            caret_bytes: 0,
            selected_all: false,
            sel_anchor: None,
            ime_preedit: String::new(),
            blink_epoch: std::time::Instant::now(),
            undo_stack: Vec::new(),
        }
    }
}

pub fn prev_char_boundary(s: &str, idx: usize) -> usize {
    let clamped = idx.min(s.len());
    s[..clamped]
        .char_indices()
        .last()
        .map(|(i, _)| i)
        .unwrap_or(0)
}

pub fn next_char_boundary(s: &str, idx: usize) -> usize {
    let clamped = idx.min(s.len());
    if clamped >= s.len() {
        return s.len();
    }
    let mut it = s[clamped..].char_indices();
    let _ = it.next();
    it.next().map(|(i, _)| clamped + i).unwrap_or(s.len())
}

impl TextInputState {
    pub fn focus_field(&mut self, field: FocusField, cur_text: &str, select_all: bool) {
        self.focused = Some(field);
        self.caret_bytes = cur_text.len();
        self.selected_all = select_all && !cur_text.is_empty();
        self.sel_anchor = if self.selected_all { Some(0) } else { None };
        self.ime_preedit.clear();
        self.blink_epoch = std::time::Instant::now();
    }

    pub fn unfocus(&mut self) {
        self.focused = None;
        self.selected_all = false;
        self.sel_anchor = None;
        self.ime_preedit.clear();
    }

    pub fn selection_range(&self, target: &str) -> Option<(usize, usize)> {
        if self.selected_all && !target.is_empty() {
            return Some((0, target.len()));
        }
        let anc = self.sel_anchor?.min(target.len());
        let cur = self.caret_bytes.min(target.len());
        if anc == cur {
            None
        } else {
            let lo = anc.min(cur);
            let hi = anc.max(cur);
            if target.is_char_boundary(lo) && target.is_char_boundary(hi) {
                Some((lo, hi))
            } else {
                None
            }
        }
    }

    #[allow(dead_code)]
    pub fn selected_text<'a>(&self, target: &'a str) -> Option<&'a str> {
        let (lo, hi) = self.selection_range(target)?;
        Some(&target[lo..hi])
    }

    fn delete_selection(&mut self, target: &mut String) -> bool {
        let Some((lo, hi)) = self.selection_range(target) else {
            self.selected_all = false;
            self.sel_anchor = None;
            return false;
        };
        target.replace_range(lo..hi, "");
        self.caret_bytes = lo;
        self.selected_all = false;
        self.sel_anchor = None;
        true
    }

    pub fn push_undo(&mut self, cur_text: &str) {
        if let Some(f) = self.focused {
            // R-3: NEVER cache plaintext API keys inside undo history!
            if f == FocusField::ApiKey {
                return;
            }
            let same_last = self
                .undo_stack
                .iter()
                .rev()
                .find(|(lf, _)| *lf == f)
                .is_some_and(|(_, ls)| ls == cur_text);
            if !same_last {
                self.undo_stack.push((f, cur_text.to_string()));
                // Keep up to 20 entries per field (bounded per field so typing in one field never wipes another)
                let cnt = self.undo_stack.iter().filter(|(lf, _)| *lf == f).count();
                if cnt > 20 {
                    if let Some(first_i) = self.undo_stack.iter().position(|(lf, _)| *lf == f) {
                        self.undo_stack.remove(first_i);
                    }
                }
            }
        }
    }

    pub fn clear_undo_for(&mut self, field: FocusField) {
        self.undo_stack.retain(|(f, _)| *f != field);
    }

    pub fn undo(&mut self, target: &mut String) -> bool {
        let Some(f) = self.focused else { return false; };
        if let Some(pos) = self.undo_stack.iter().rposition(|(lf, _)| *lf == f) {
            let (_, prev) = self.undo_stack.remove(pos);
            *target = prev;
            self.caret_bytes = target.len();
            self.selected_all = false;
            self.blink_epoch = std::time::Instant::now();
            return true;
        }
        false
    }

    pub fn insert_str(&mut self, target: &mut String, text: &str) {
        let cleaned: String = text.chars().filter(|c| !matches!(c, '\r' | '\n' | '\0')).collect();
        if cleaned.is_empty() {
            return;
        }
        self.push_undo(target);
        let _ = self.delete_selection(target);
        let safe_pos = if target.is_char_boundary(self.caret_bytes) {
            self.caret_bytes
        } else {
            prev_char_boundary(target, self.caret_bytes)
        };
        target.insert_str(safe_pos, &cleaned);
        self.caret_bytes = safe_pos + cleaned.len();
        self.blink_epoch = std::time::Instant::now();
    }

    pub fn backspace(&mut self, target: &mut String) {
        if self.selection_range(target).is_some() {
            self.push_undo(target);
            let _ = self.delete_selection(target);
            self.blink_epoch = std::time::Instant::now();
            return;
        }
        let pos = self.caret_bytes.min(target.len());
        if pos == 0 {
            return;
        }
        self.push_undo(target);
        let prev = prev_char_boundary(target, pos);
        target.replace_range(prev..pos, "");
        self.caret_bytes = prev;
        self.blink_epoch = std::time::Instant::now();
    }

    pub fn delete(&mut self, target: &mut String) {
        if self.selection_range(target).is_some() {
            self.push_undo(target);
            let _ = self.delete_selection(target);
            self.blink_epoch = std::time::Instant::now();
            return;
        }
        let pos = self.caret_bytes.min(target.len());
        if pos >= target.len() {
            return;
        }
        self.push_undo(target);
        let next = next_char_boundary(target, pos);
        target.replace_range(pos..next, "");
        self.blink_epoch = std::time::Instant::now();
    }

    pub fn move_left_ext(&mut self, target: &str, extend: bool) {
        if extend {
            if self.sel_anchor.is_none() {
                self.sel_anchor = Some(self.caret_bytes.min(target.len()));
            }
            self.selected_all = false;
        } else if let Some((lo, _)) = self.selection_range(target) {
            self.caret_bytes = lo;
            self.selected_all = false;
            self.sel_anchor = None;
            self.blink_epoch = std::time::Instant::now();
            return;
        } else {
            self.selected_all = false;
            self.sel_anchor = None;
        }
        self.caret_bytes = prev_char_boundary(target, self.caret_bytes.min(target.len()));
        self.blink_epoch = std::time::Instant::now();
    }

    pub fn move_right_ext(&mut self, target: &str, extend: bool) {
        if extend {
            if self.sel_anchor.is_none() {
                self.sel_anchor = Some(self.caret_bytes.min(target.len()));
            }
            self.selected_all = false;
        } else if let Some((_, hi)) = self.selection_range(target) {
            self.caret_bytes = hi;
            self.selected_all = false;
            self.sel_anchor = None;
            self.blink_epoch = std::time::Instant::now();
            return;
        } else {
            self.selected_all = false;
            self.sel_anchor = None;
        }
        self.caret_bytes = next_char_boundary(target, self.caret_bytes.min(target.len()));
        self.blink_epoch = std::time::Instant::now();
    }

    pub fn home_ext(&mut self, target: &str, extend: bool) {
        if extend {
            if self.sel_anchor.is_none() {
                self.sel_anchor = Some(self.caret_bytes.min(target.len()));
            }
            self.selected_all = false;
        } else {
            self.selected_all = false;
            self.sel_anchor = None;
        }
        self.caret_bytes = 0;
        self.blink_epoch = std::time::Instant::now();
    }

    pub fn end_ext(&mut self, target: &str, extend: bool) {
        if extend {
            if self.sel_anchor.is_none() {
                self.sel_anchor = Some(self.caret_bytes.min(target.len()));
            }
            self.selected_all = false;
        } else {
            self.selected_all = false;
            self.sel_anchor = None;
        }
        self.caret_bytes = target.len();
        self.blink_epoch = std::time::Instant::now();
    }

    #[allow(dead_code)]
    pub fn move_left(&mut self, target: &str) {
        self.move_left_ext(target, false);
    }

    #[allow(dead_code)]
    pub fn move_right(&mut self, target: &str) {
        self.move_right_ext(target, false);
    }

    #[allow(dead_code)]
    pub fn home(&mut self) {
        self.selected_all = false;
        self.sel_anchor = None;
        self.caret_bytes = 0;
        self.blink_epoch = std::time::Instant::now();
    }

    #[allow(dead_code)]
    pub fn end(&mut self, target: &str) {
        self.selected_all = false;
        self.sel_anchor = None;
        self.caret_bytes = target.len();
        self.blink_epoch = std::time::Instant::now();
    }

    /// Sets caret (and optionally extends selection) from mouse drag inside a text input.
    pub fn set_caret_from_drag(&mut self, target: &str, byte_idx: usize, extend: bool) {
        let mut clamped = byte_idx.min(target.len());
        while clamped > 0 && !target.is_char_boundary(clamped) {
            clamped -= 1;
        }
        if extend {
            if self.sel_anchor.is_none() {
                self.sel_anchor = Some(self.caret_bytes.min(target.len()));
            }
            self.selected_all = false;
        } else {
            self.selected_all = false;
            self.sel_anchor = Some(clamped);
        }
        self.caret_bytes = clamped;
        self.blink_epoch = std::time::Instant::now();
    }

    pub fn caret_visible(&self) -> bool {
        (self.blink_epoch.elapsed().as_millis() / 520) % 2 == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_chinese_caret_and_editing_stay_valid() {
        let mut s = String::from("C:\\素材视频");
        let mut st = TextInputState::default();
        st.focus_field(FocusField::AiPath, &s, false);
        st.move_left(&s);
        st.insert_str(&mut s, "测试");
        assert_eq!(s, "C:\\素材视测试频");
        st.backspace(&mut s);
        assert_eq!(s, "C:\\素材视测频");
        st.move_left(&s);
        st.delete(&mut s);
        assert_eq!(s, "C:\\素材视频");
        st.focus_field(FocusField::AiPath, &s, true);
        st.insert_str(&mut s, "D:\\New");
        assert_eq!(s, "D:\\New");
        assert!(st.undo(&mut s));
        assert_eq!(s, "C:\\素材视频");

        // R-3: ApiKey must NEVER be stored in undo history!
        let mut key = String::from("sk-old-secret-111");
        st.focus_field(FocusField::ApiKey, &key, true);
        st.insert_str(&mut key, "sk-new-222");
        assert!(!st.undo(&mut key), "R-3: ApiKey must never undo back to previous plaintext secret");
        st.clear_undo_for(FocusField::AiPath);

        // Shift+Arrow partial selection & replacement
        let mut p = String::from("Hello中文World");
        st.focus_field(FocusField::AiPath, &p, false);
        st.home_ext(&p, false);
        for _ in 0..5 { st.move_right_ext(&p, false); }
        st.move_right_ext(&p, true);
        st.move_right_ext(&p, true);
        assert_eq!(st.selected_text(&p), Some("中文"));
        st.insert_str(&mut p, "Rust");
        assert_eq!(p, "HelloRustWorld");

        // Mouse drag selection across ASCII + CJK boundaries
        let mut d = String::from("C:\\素材\\abc.mp4");
        st.focus_field(FocusField::AiPath, &d, false);
        st.set_caret_from_drag(&d, 3, false);
        st.set_caret_from_drag(&d, 9, true);
        assert_eq!(st.selected_text(&d), Some("素材"));
        st.insert_str(&mut d, "视频");
        assert_eq!(d, "C:\\视频\\abc.mp4");
    }
}
