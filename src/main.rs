use std::io::{self, Write};
use std::time::{Duration, Instant};

use clap::Parser;
use ratatui::DefaultTerminal;
use ratatui::crossterm::cursor::SetCursorStyle;
use ratatui::crossterm::event::{self, DisableBracketedPaste, EnableBracketedPaste};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};

use gpg_vault_tui::app::{App, InputMode, Suspend};
use gpg_vault_tui::config::{Cli, CliCommand, Config};
use gpg_vault_tui::gpg::Gpg;
use gpg_vault_tui::secret::harden_process;
use gpg_vault_tui::ui::{self, Theme};

fn main() {
    harden_process();
    let cli = Cli::parse();
    if let Some(CliCommand::Update(args)) = &cli.command {
        std::process::exit(gpg_vault_tui::update::run(args));
    }
    let cfg = match Config::load(&cli) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("gpg-vault-tui: config error: {e}");
            std::process::exit(2);
        }
    };
    let gpg = Gpg::new(&cfg.gpg.binary);
    if let Err(e) = gpg.version() {
        eprintln!(
            "gpg-vault-tui: cannot run `{}` ({e}).\nInstall GnuPG >= 2.2 or point --gpg / gpg.binary at it.",
            cfg.gpg.binary
        );
        std::process::exit(1);
    }

    let mut terminal = ratatui::init();
    let _ = execute!(io::stdout(), EnableBracketedPaste);
    let mut app = App::new(cfg, gpg);
    let result = run(&mut terminal, &mut app);
    app.shutdown();
    let _ = execute!(
        io::stdout(),
        DisableBracketedPaste,
        SetCursorStyle::DefaultUserShape
    );
    ratatui::restore();
    if let Err(e) = result {
        eprintln!("gpg-vault-tui: {e}");
        std::process::exit(1);
    }
}

fn run(terminal: &mut DefaultTerminal, app: &mut App) -> io::Result<()> {
    let theme = Theme::new(&app.cfg.ui.accent, app.cfg.ui.mono);
    let tick = Duration::from_millis(app.cfg.ui.tick_rate_ms);
    let mut last_tick = Instant::now();
    let mut shown_mode = None;
    loop {
        terminal.draw(|f| ui::draw(f, app, &theme))?;
        // Vim-like cursor: a bar while inserting, a block otherwise.
        let mode = app.input_mode();
        if shown_mode != Some(mode) {
            let style = if mode == InputMode::Insert {
                SetCursorStyle::SteadyBar
            } else {
                SetCursorStyle::SteadyBlock
            };
            let _ = execute!(io::stdout(), style);
            shown_mode = Some(mode);
        }
        let timeout = tick.saturating_sub(last_tick.elapsed());
        if event::poll(timeout)? {
            app.handle_event(event::read()?);
        }
        if last_tick.elapsed() >= tick {
            app.on_tick();
            last_tick = Instant::now();
        }
        app.drain_worker();
        if let Some(s) = app.suspend.take() {
            shown_mode = None;
            with_suspended(terminal, || match s {
                Suspend::Shell => {
                    run_shell();
                    app.reload_keys();
                }
                Suspend::GpgTty => {
                    println!(
                        "gpg-vault-tui: gpg needs your passphrase (pinentry on this terminal)…"
                    );
                    app.run_tty_job();
                }
            })?;
        }
        if app.should_quit {
            return Ok(());
        }
    }
}

/// Hand the real terminal to a child process, then restore the TUI.
fn with_suspended(terminal: &mut DefaultTerminal, f: impl FnOnce()) -> io::Result<()> {
    execute!(
        io::stdout(),
        DisableBracketedPaste,
        SetCursorStyle::DefaultUserShape,
        LeaveAlternateScreen
    )?;
    disable_raw_mode()?;
    let _ = io::stdout().flush();
    f();
    enable_raw_mode()?;
    execute!(io::stdout(), EnterAlternateScreen, EnableBracketedPaste)?;
    terminal.clear()
}

fn run_shell() {
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    println!("gpg-vault-tui: dropped into {shell} — manage keys with gpg, then `exit` to return.");
    if let Err(e) = std::process::Command::new(&shell).status() {
        eprintln!("cannot start {shell}: {e}");
        std::thread::sleep(Duration::from_secs(2));
    }
}
