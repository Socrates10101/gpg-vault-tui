//! Rendering. Reads `App` state; the only mutation is scroll clamping.

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Wrap};

use crate::anim::frame::{self, CellKind, Ctx, FLine, View};
use crate::anim::{Kind, Phase};
use crate::app::{App, InputMode, Level, OutputKind, Overlay};
use crate::config::parse_hex_color;
use crate::detect::Mode;
use crate::editor::{char_width, wrap_rows};
use crate::gpg::SigStatus;
use crate::photo::{Attachment, FileKind};

pub struct Theme {
    pub accent: Style,
    pub header: Style,
    pub glyph: Style,
    pub mid: Style,
    pub dim: Style,
    pub plain: Style,
    pub ok: Style,
    pub err: Style,
    pub warn: Style,
    pub badge: Style,
    pub selection: Style,
    /// Truecolor is allowed (photo previews need it).
    pub color: bool,
}

impl Theme {
    pub fn new(accent_hex: &str, mono: bool) -> Self {
        if mono {
            let bold = Style::new().add_modifier(Modifier::BOLD);
            let dim = Style::new().add_modifier(Modifier::DIM);
            return Self {
                accent: bold,
                header: bold,
                glyph: bold,
                mid: dim,
                dim,
                plain: Style::new(),
                ok: bold,
                err: bold.add_modifier(Modifier::REVERSED),
                warn: bold,
                badge: Style::new().add_modifier(Modifier::REVERSED | Modifier::BOLD),
                selection: Style::new().add_modifier(Modifier::REVERSED),
                color: false,
            };
        }
        let (r, g, b) = parse_hex_color(accent_hex).unwrap_or((0x6d, 0x4a, 0xff));
        let accent = Color::Rgb(r, g, b);
        Self {
            accent: Style::new().fg(accent),
            header: Style::new().fg(accent).add_modifier(Modifier::BOLD),
            glyph: Style::new().fg(accent),
            mid: Style::new().fg(accent).add_modifier(Modifier::DIM),
            dim: Style::new().fg(Color::DarkGray),
            plain: Style::new(),
            ok: Style::new().fg(Color::Green).add_modifier(Modifier::BOLD),
            err: Style::new().fg(Color::Red).add_modifier(Modifier::BOLD),
            warn: Style::new().fg(Color::Yellow),
            badge: Style::new()
                .bg(accent)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
            selection: Style::new().add_modifier(Modifier::REVERSED),
            color: true,
        }
    }

    fn cell(&self, k: CellKind) -> Style {
        match k {
            CellKind::Plain => self.plain,
            CellKind::Dim => self.dim,
            CellKind::Glyph => self.glyph,
            CellKind::Mid => self.mid,
            CellKind::Header => self.header,
        }
    }
}

fn to_lines(frame: Vec<FLine>, theme: &Theme) -> Vec<Line<'static>> {
    frame
        .into_iter()
        .map(|l| {
            Line::from(
                l.into_iter()
                    .map(|s| Span::styled(s.text, theme.cell(s.kind)))
                    .collect::<Vec<_>>(),
            )
        })
        .collect()
}

/// Shorten "Name <mail>" to "mail" for the status bar.
fn short_uid(uid: &str) -> &str {
    match (uid.find('<'), uid.rfind('>')) {
        (Some(a), Some(b)) if b > a + 1 => &uid[a + 1..b],
        _ => uid,
    }
}

pub fn draw(f: &mut Frame, app: &mut App, theme: &Theme) {
    let [top, bottom, status] = Layout::vertical([
        Constraint::Percentage(38),
        Constraint::Min(5),
        Constraint::Length(1),
    ])
    .areas(f.area());

    draw_input(f, app, theme, top);
    draw_output(f, app, theme, bottom);
    draw_status(f, app, theme, status);

    match &app.overlay {
        Overlay::None => {}
        Overlay::Help => draw_help(f, theme),
        Overlay::Picker { .. } => draw_picker(f, app, theme),
        Overlay::Passphrase(_) => draw_passphrase(f, app, theme),
    }
}

fn pane<'a>(title: &'a str, theme: &Theme, focused: bool) -> Block<'a> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(if focused { theme.accent } else { theme.dim })
        .title(Line::styled(format!(" {title} "), theme.header))
}

/// A file: its label on the first line, then the photo preview (or a note
/// on why there is none).
fn draw_file(f: &mut Frame, file: &mut Attachment, theme: &Theme, area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let label = Line::styled(file.label(), theme.accent);
    let note = match (&file.preview, file.kind) {
        (Some(_), _) if theme.color => None,
        (Some(_), _) => Some("no preview with --mono"),
        (None, FileKind::Heic) => {
            Some("HEIC has no preview here — it is encrypted / decrypted as is")
        }
        (None, FileKind::Image(_)) => {
            Some("cannot decode this image — it is encrypted / decrypted as is")
        }
        (None, _) => None,
    };
    let mut head = vec![label];
    if let Some(n) = note {
        head.push(Line::styled(n, theme.dim));
    }
    let head_h = head.len() as u16;
    f.render_widget(Paragraph::new(head).wrap(Wrap { trim: true }), area);
    let Some(preview) = file.preview.as_mut().filter(|_| theme.color) else {
        return;
    };
    let img = Rect {
        y: area.y + head_h,
        height: area.height.saturating_sub(head_h),
        ..area
    };
    if img.height == 0 {
        return;
    }
    let g = preview.grid(img.width, img.height);
    let rgb = |c: [u8; 3]| Color::Rgb(c[0], c[1], c[2]);
    let lines: Vec<Line> = (0..g.rows)
        .map(|y| {
            let has_bottom = (y as u32) * 2 + 1 < g.px_rows;
            Line::from(
                (0..g.cols)
                    .map(|x| {
                        let mut st = Style::new().fg(rgb(g.top(x, y)));
                        if has_bottom {
                            st = st.bg(rgb(g.bottom(x, y)));
                        }
                        Span::styled("▀", st)
                    })
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    let x = img.x + (img.width - g.cols) / 2;
    let at = Rect::new(x, img.y, g.cols, g.rows.min(img.height));
    f.render_widget(Paragraph::new(lines), at);
}

fn draw_input(f: &mut Frame, app: &mut App, theme: &Theme, area: Rect) {
    let focused = matches!(app.overlay, Overlay::None);
    if let Some(file) = app.attachment.as_mut() {
        let arrow = format!(" ⏎ {} ", app.mode.label().to_lowercase());
        let block = pane("INPUT", theme, focused)
            .title_top(Line::styled(" [FILE] ", theme.dim).right_aligned())
            .title_bottom(Line::styled(" Ctrl+K removes ", theme.dim).left_aligned())
            .title_bottom(Line::styled(arrow, theme.accent).right_aligned());
        let inner = block.inner(area);
        f.render_widget(block, area);
        draw_file(f, file, theme, inner);
        return;
    }
    let mode_tag = format!("[{}]", app.input_mode().label());
    let arrow = format!(" ⏎ {} ", app.mode.label().to_lowercase());
    let block = pane("INPUT", theme, focused)
        .title_top(Line::styled(format!(" {mode_tag} "), theme.dim).right_aligned())
        .title_bottom(Line::styled(arrow, theme.accent).right_aligned());
    let inner = block.inner(area);
    f.render_widget(block, area);

    let width = inner.width as usize;
    let height = inner.height as usize;
    if width == 0 || height == 0 {
        return;
    }
    if app.editor.is_empty() {
        let hint = Paragraph::new(Line::styled(
            "type or paste text · paste a PGP block to decrypt · :e <file> for a photo · Esc then Space ? for help",
            theme.dim,
        ))
        .wrap(Wrap { trim: false });
        f.render_widget(hint, inner);
    }
    let rows = app.editor.visual_rows(width);
    let (crow, ccol) = app.editor.cursor_visual(&rows);
    if crow < app.input_scroll {
        app.input_scroll = crow;
    } else if crow >= app.input_scroll + height {
        app.input_scroll = crow + 1 - height;
    }
    app.input_scroll = app.input_scroll.min(rows.len().saturating_sub(1));
    let chars = app.editor.chars();
    let sel = app.vim.selection(&app.editor);
    let linewise = app.input_mode() == InputMode::VisualLine;
    let lines: Vec<Line> = rows
        .iter()
        .skip(app.input_scroll)
        .take(height)
        .map(|r| {
            let plain = || Line::from(chars[r.start..r.end].iter().collect::<String>());
            let Some((s, e)) = sel else { return plain() };
            // `e` is exclusive. An empty row shows one selected cell when the
            // selection covers its line break (or the line, in V-LINE).
            let empty_hit =
                r.start == r.end && s <= r.start && (e > r.end || (linewise && r.start <= e));
            let (a, b) = (s.clamp(r.start, r.end), e.clamp(r.start, r.end));
            if a == b && !empty_hit {
                return plain();
            }
            let text = |x: usize, y: usize| chars[x..y].iter().collect::<String>();
            let mut spans = vec![
                Span::raw(text(r.start, a)),
                Span::styled(text(a, b), theme.selection),
                Span::raw(text(b, r.end)),
            ];
            if empty_hit {
                spans.push(Span::styled(" ", theme.selection));
            }
            Line::from(spans)
        })
        .collect();
    if !app.editor.is_empty() {
        f.render_widget(Paragraph::new(lines), inner);
    }
    if focused && !app.anim.is_busy() && app.cmdline.is_none() {
        let x = inner.x + (ccol.min(width.saturating_sub(1))) as u16;
        let y = inner.y + (crow - app.input_scroll) as u16;
        f.set_cursor_position(Position::new(x, y));
    }
}

fn sig_title(sig: &SigStatus, theme: &Theme) -> Option<Line<'static>> {
    let (text, style) = match sig {
        SigStatus::None => return None,
        SigStatus::Good { uid, trust, .. } => {
            (format!(" ✔ Good signature · {uid} [{trust}] "), theme.ok)
        }
        SigStatus::Bad { uid } => (format!(" ✖ BAD SIGNATURE · {uid} "), theme.err),
        SigStatus::ExpiredKey { uid } => {
            (format!(" ! signature by expired key · {uid} "), theme.warn)
        }
        SigStatus::Revoked { uid } => (format!(" ✖ signature by REVOKED key · {uid} "), theme.err),
        SigStatus::Unverifiable { keyid } => (
            format!(" ? unverified signature · no public key 0x{keyid} "),
            theme.warn,
        ),
    };
    Some(Line::styled(text, style).right_aligned())
}

fn draw_output(f: &mut Frame, app: &mut App, theme: &Theme, area: Rect) {
    let mut block = pane("OUTPUT", theme, false);
    if app.anim.phase == Phase::Done {
        if let Some(t) = sig_title(&app.output.sig, theme) {
            block = block.title_top(t);
        }
        if let Some(file) = &app.output.file {
            block = block.title_bottom(
                Line::styled(format!(" :w saves as {} ", file.name), theme.accent).right_aligned(),
            );
        }
        if app.output.kind == OutputKind::Ciphertext {
            let n = app.recipients.len();
            block = block.title_bottom(
                Line::styled(
                    format!(" armored · {n} recipient{} ", if n == 1 { "" } else { "s" }),
                    theme.dim,
                )
                .right_aligned(),
            );
        }
    }
    let inner = block.inner(area);
    f.render_widget(block, area);
    let width = inner.width as usize;
    let height = inner.height as usize;
    if width == 0 || height == 0 {
        return;
    }

    let anim = &app.anim;
    let ctx = |start: u64, len: u64| Ctx {
        seed: anim.seed,
        run: anim.run,
        tick: anim.tick,
        t: anim.tick - start,
        len,
        glyphs: app.cfg.ui.glyphs.into(),
    };

    if anim.phase == Phase::Failed {
        let mut lines = vec![Line::from(vec![
            Span::styled("✖ ", theme.err),
            Span::styled(
                app.output
                    .failure
                    .as_ref()
                    .map(|f| f.label())
                    .unwrap_or_default(),
                theme.err,
            ),
        ])];
        lines.push(Line::raw(""));
        lines.extend(
            app.output
                .messages
                .iter()
                .map(|m| Line::styled(m.clone(), theme.dim)),
        );
        lines.push(Line::raw(""));
        lines.push(Line::styled(
            "INPUT was kept. Fix and press Ctrl+S to retry.",
            theme.dim,
        ));
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
        return;
    }

    if anim.phase == Phase::Done
        && let Some(file) = app.output.file.as_mut()
    {
        draw_file(f, file, theme, inner);
        return;
    }

    // Total wrapped rows of the final text, for scroll clamping.
    let total = match anim.phase {
        Phase::Done => wrap_rows(app.output.text.as_slice(), width).len(),
        _ => 0,
    };
    app.output_scroll = app.output_scroll.min(total.saturating_sub(height));
    let scroll = app.output_scroll;
    let view = View {
        width,
        max_rows: scroll + height,
    };

    let fl = match anim.phase {
        Phase::Idle => {
            let hint = vec![
                Line::styled(
                    "Ctrl+S  run    Esc  NORMAL (vim keys)    Enter  run (NORMAL)",
                    theme.dim,
                ),
                Line::styled(
                    "Space k  recipients   Space s  sign   Space y  copy   Space o  output→input",
                    theme.dim,
                ),
                Line::styled(
                    ":e <file>  open a photo / file   Space p  paste a photo   :w <file>  save OUTPUT",
                    theme.dim,
                ),
                Line::styled(
                    "Tab  ENCRYPT/DECRYPT   :sh  shell   Space ?  help   :q  quit",
                    theme.dim,
                ),
            ];
            f.render_widget(Paragraph::new(hint), inner);
            return;
        }
        Phase::Scrambling { start } => {
            if !anim.timing.enabled {
                f.render_widget(Paragraph::new(Line::styled("working…", theme.dim)), inner);
                return;
            }
            let c = ctx(start, anim.scramble_ticks());
            match anim.kind {
                Kind::Encrypt => frame::encrypt_scramble(app.source.as_slice(), view, c),
                Kind::Decrypt => frame::decrypt_scramble(app.source.as_slice(), view, c),
            }
        }
        Phase::Revealing { start, len } => {
            let c = ctx(start, len);
            match anim.kind {
                Kind::Encrypt => frame::encrypt_reveal(app.output.text.as_slice(), view, c),
                Kind::Decrypt => frame::decrypt_reveal(app.output.text.as_slice(), view, c),
            }
        }
        Phase::Done => frame::settled(
            app.output.text.as_slice(),
            view,
            app.output.kind == OutputKind::Ciphertext,
        ),
        Phase::Failed => unreachable!(),
    };
    let p = Paragraph::new(to_lines(fl, theme))
        .wrap(Wrap { trim: false })
        .scroll((scroll.min(u16::MAX as usize) as u16, 0));
    f.render_widget(p, inner);
}

fn meter(progress: f64) -> String {
    let filled = (progress * 4.0).floor() as usize;
    (0..4).map(|i| if i < filled { '▮' } else { '▯' }).collect()
}

fn draw_status(f: &mut Frame, app: &App, theme: &Theme, area: Rect) {
    if let Some(cmd) = &app.cmdline {
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(":", theme.accent),
                Span::raw(cmd.clone()),
                Span::styled("█", theme.accent),
            ])),
            area,
        );
        return;
    }
    let mut spans = vec![Span::styled(
        format!(
            " {}{} ",
            app.mode.label(),
            if app.mode_override { "*" } else { "" }
        ),
        theme.badge,
    )];
    if app.mode == Mode::Encrypt {
        let who = match app.recipients.as_slice() {
            [] => "(no recipient — Space k)".to_string(),
            [one] => short_uid(&one.label).to_string(),
            [first, rest @ ..] => format!("{} (+{})", short_uid(&first.label), rest.len()),
        };
        spans.push(Span::styled(format!(" → {who} "), theme.accent));
        spans.push(Span::styled(
            format!(" sign:{} ", if app.sign { "on" } else { "off" }),
            if app.sign { theme.accent } else { theme.dim },
        ));
    }
    spans.push(Span::styled(
        format!(" {} ", meter(app.anim.progress())),
        theme.accent,
    ));
    if app.waiting_pinentry {
        spans.push(Span::styled(" ⌛ waiting for pinentry ", theme.warn));
    } else if let Some(fl) = &app.flash {
        let style = match fl.level {
            Level::Info => theme.dim,
            Level::Warn => theme.warn,
            Level::Error => theme.err,
        };
        spans.push(Span::styled(format!(" {} ", fl.text), style));
    }
    let left = Line::from(spans);
    let showcmd = app.vim.showcmd();
    let hint = if app.pending_leader {
        " k:keys s:sign y:copy o:reuse p:photo m:mode ?:help ".to_string()
    } else if !showcmd.is_empty() {
        format!(" {showcmd} ")
    } else {
        match app.input_mode() {
            InputMode::Insert => " Esc:normal  Ctrl+S:run ".to_string(),
            InputMode::Normal => " Enter:run  Space:menu  :q  Space ?:help ".to_string(),
            InputMode::Visual | InputMode::VisualLine => " d/c/y  Esc ".to_string(),
        }
    };
    let right = Line::styled(
        hint,
        if app.pending_leader {
            theme.accent
        } else {
            theme.dim
        },
    )
    .right_aligned();
    f.render_widget(Paragraph::new(right), area);
    f.render_widget(Paragraph::new(left), area);
}

fn modal(f: &mut Frame, theme: &Theme, title: &str, w: u16, h: u16) -> Rect {
    let area = f.area().centered(
        Constraint::Length(w.min(f.area().width)),
        Constraint::Length(h.min(f.area().height)),
    );
    f.render_widget(Clear, area);
    let block = Block::bordered()
        .border_type(BorderType::Double)
        .border_style(theme.accent)
        .title(Line::styled(format!(" {title} "), theme.header));
    let inner = block.inner(area);
    f.render_widget(block, area);
    inner
}

const HELP: &[(&str, &str)] = &[
    ("Ctrl+S", "run (any mode)"),
    ("Enter", "run (NORMAL)"),
    ("i a I A o O", "insert (Esc back to NORMAL)"),
    ("h j k l w b e 0 ^ $", "move (counts: 3w, 5j, 10G)"),
    ("gg G", "first / last line"),
    ("d c y + move", "delete / change / yank (dd cc yy)"),
    ("x X s S D C Y", "short forms"),
    ("p P", "put (app-internal register)"),
    ("r J", "replace char / join lines"),
    ("u Ctrl+R", "undo / redo"),
    ("v V", "visual / visual line"),
    ("Space k", "pick recipients"),
    ("Space s", "toggle signing"),
    ("Space y", "copy OUTPUT to clipboard"),
    ("Space o", "move OUTPUT to INPUT"),
    (":e <file>", "open a photo / file"),
    ("Space p", "paste a photo (local clipboard)"),
    (":w <file>", "save OUTPUT (:w! overwrites)"),
    ("Tab / Space m", "switch ENCRYPT / DECRYPT"),
    ("PgUp PgDn", "scroll OUTPUT"),
    ("Ctrl+K", "clear everything"),
    (":w  :q  :wq  ZZ", "copy (save a file) / quit / + quit"),
    (":sh", "shell (gpg key management)"),
    ("Ctrl+C", "quit"),
    ("any key", "skip animation"),
];

fn draw_help(f: &mut Frame, theme: &Theme) {
    let inner = modal(f, theme, "keys", 62, HELP.len() as u16 + 4);
    let mut lines: Vec<Line> = HELP
        .iter()
        .map(|(k, d)| {
            Line::from(vec![
                Span::styled(format!("{k:>20}  "), theme.accent),
                Span::raw(*d),
            ])
        })
        .collect();
    lines.push(Line::raw(""));
    lines.push(Line::styled("press any key", theme.dim).centered());
    f.render_widget(Paragraph::new(lines), inner);
}

fn pad_to(s: &str, w: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let cw = char_width(c);
        if used + cw > w {
            break;
        }
        out.push(c);
        used += cw;
    }
    out.extend(std::iter::repeat_n(' ', w.saturating_sub(used)));
    out
}

fn draw_picker(f: &mut Frame, app: &App, theme: &Theme) {
    let Overlay::Picker { picker, .. } = &app.overlay else {
        return;
    };
    let w = f.area().width.saturating_sub(8).clamp(40, 100);
    let h = f.area().height.saturating_sub(6).clamp(8, 24);
    let inner = modal(f, theme, "recipients", w, h);
    let [filter, list, hint] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(1),
        Constraint::Length(1),
    ])
    .areas(inner);

    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("› ", theme.accent),
            Span::raw(picker.filter.clone()),
            Span::styled("█", theme.accent),
        ])),
        filter,
    );

    let visible = picker.visible();
    let rows = list.height as usize;
    let first = picker.cursor.saturating_sub(rows.saturating_sub(1));
    let uid_w = (list.width as usize)
        .saturating_sub(4 + 18 + 12 + 10)
        .max(10);
    let lines: Vec<Line> = visible
        .iter()
        .enumerate()
        .skip(first)
        .take(rows)
        .map(|(pos, &i)| {
            let k = &picker.keys[i];
            let mark = if picker.selected.contains(&k.fpr) {
                "[x] "
            } else {
                "[ ] "
            };
            let text = format!(
                "{mark}{}{:<18}{:<12}{}",
                pad_to(&k.uid, uid_w),
                k.short_id(),
                k.expiry_label(),
                k.validity_label()
            );
            let mut style = if k.usable() { Style::new() } else { theme.dim };
            if pos == picker.cursor {
                style = style.add_modifier(Modifier::REVERSED);
            }
            Line::styled(text, style)
        })
        .collect();
    if lines.is_empty() {
        f.render_widget(
            Paragraph::new(Line::styled("no matching keys", theme.dim)),
            list,
        );
    } else {
        f.render_widget(Paragraph::new(lines), list);
    }
    let current = match app.recipients.as_slice() {
        [] => String::new(),
        [one] => format!("now: {} · Enter keeps it · ", short_uid(&one.label)),
        [first, rest @ ..] => format!(
            "now: {} (+{}) · Enter keeps them · ",
            short_uid(&first.label),
            rest.len()
        ),
    };
    f.render_widget(
        Paragraph::new(Line::styled(
            format!("{current}type to filter · ↑↓ move · Space multi-select · Enter confirm · Esc cancel"),
            theme.dim,
        )),
        hint,
    );
}

fn draw_passphrase(f: &mut Frame, app: &App, theme: &Theme) {
    let Overlay::Passphrase(m) = &app.overlay else {
        return;
    };
    let inner = modal(f, theme, "passphrase", 52, 7);
    let what = match app.anim.kind {
        Kind::Encrypt => "unlock your signing key",
        Kind::Decrypt => "unlock your secret key",
    };
    let dots: String = "●".repeat(m.input.chars().count().min(40));
    let mut lines = vec![
        Line::styled(what, theme.dim),
        Line::from(vec![
            Span::styled("› ", theme.accent),
            Span::raw(dots),
            Span::styled("█", theme.accent),
        ]),
    ];
    if m.pending {
        lines.push(Line::styled("checking…", theme.dim));
    } else if let Some(e) = &m.error {
        lines.push(Line::styled(e.clone(), theme.err));
    } else {
        lines.push(Line::raw(""));
    }
    lines.push(Line::styled(
        "Enter submit · Esc cancel · via loopback pinentry",
        theme.dim,
    ));
    f.render_widget(Paragraph::new(lines), inner);
}

#[cfg(test)]
mod tests {
    use super::meter;

    #[test]
    fn meter_is_full_only_when_finished() {
        assert_eq!(meter(0.0), "▯▯▯▯");
        assert_eq!(meter(0.45), "▮▯▯▯");
        assert_eq!(meter(0.99), "▮▮▮▯");
        assert_eq!(meter(1.0), "▮▮▮▮");
    }
}
