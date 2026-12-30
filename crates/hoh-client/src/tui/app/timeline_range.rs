//! A local draft. Enter requests a new Timeline window, Esc discards the draft.
use super::*;
use crate::timeline::TimelineRange;

#[derive(Debug)]
pub(super) struct RangeDialog {
    fields: [String; 3],
    active: usize,
    error: Option<&'static str>,
}

impl RangeDialog {
    fn append(&mut self, digits: &str) {
        let field = &mut self.fields[self.active];
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            self.error = Some("请输入数字");
        } else if field.len() + digits.len() > 19 {
            self.error = Some("数字超出范围");
        } else {
            field.push_str(digits);
            self.error = None;
        }
    }

    fn parse(&mut self) -> Option<TimelineRange> {
        let mut values = [None; 3];
        for (i, field) in self.fields.iter().enumerate() {
            if !field.is_empty() {
                let Ok(n) = field.parse::<i64>() else {
                    self.active = i;
                    self.error = Some("数字超出范围");
                    return None;
                };
                values[i] = Some(n);
            }
        }
        let [after_seq, before_seq, watermark] = values;
        Some(TimelineRange {
            after_seq,
            before_seq,
            watermark,
        })
    }
}

impl App {
    pub(super) fn open_range(&mut self, range: TimelineRange) {
        self.range_dialog = Some(RangeDialog {
            fields: [range.after_seq, range.before_seq, range.watermark]
                .map(|n| n.map(|v| v.to_string()).unwrap_or_default()),
            active: 0,
            error: None,
        });
        self.push_layer(Layer::TimelineRange);
    }

    pub(super) fn close_range(&mut self) {
        self.range_dialog = None;
        self.pop_layer(Layer::TimelineRange);
    }

    pub(super) fn range_key(&mut self, key: KeyEvent) {
        let Some(dialog) = self.range_dialog.as_mut() else {
            return;
        };
        match key.code {
            KeyCode::Esc => self.close_range(),
            KeyCode::Enter => {
                if dialog.error.is_none()
                    && let Some(range) = dialog.parse()
                {
                    self.close_range();
                    self.request_range(range);
                }
            }
            KeyCode::Tab | KeyCode::BackTab => {
                let back =
                    key.code == KeyCode::BackTab || key.modifiers.contains(KeyModifiers::SHIFT);
                dialog.active = (dialog.active + if back { 2 } else { 1 }) % 3;
                dialog.error = None;
            }
            KeyCode::Backspace => {
                dialog.fields[dialog.active].pop();
                dialog.error = None;
            }
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                dialog.fields[dialog.active].clear();
                dialog.error = None;
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
            {
                dialog.append(c.encode_utf8(&mut [0; 4]));
            }
            _ => {}
        }
    }

    pub(super) fn range_paste(&mut self, text: &str) {
        if let Some(dialog) = self.range_dialog.as_mut() {
            dialog.append(text);
        }
    }

    pub(super) fn draw_range(&self, frame: &mut Frame, body: Rect) {
        if let Some(dialog) = &self.range_dialog {
            let labels = ["大于 seq", "小于 seq", "截至水位"];
            let rows = labels
                .iter()
                .zip(&dialog.fields)
                .map(|(label, value)| format!("{label} {value}"))
                .collect::<Vec<_>>();
            let dot = self.look.icon(Icon::Dot);
            let keys = format!("Tab/Shift+Tab 切换 {dot} Enter 应用 {dot} Esc 返回");
            let hint = dialog.error.unwrap_or(&keys);
            Self::draw_options(
                frame,
                body,
                &format!(" 范围 {dot} {hint} "),
                &rows,
                dialog.active,
                self.look,
            );
        }
    }
}
