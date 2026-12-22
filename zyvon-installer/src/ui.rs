//! Interactive guided installer UI (ratatui + crossterm).
//!
//! Modeled on archinstall: a single scrolling menu of steps you jump between
//! before hitting "Install". Every step has a sane default, so a fresh disk
//! installs end-to-end with basically Enter, Enter, Enter. Everything works
//! without internet; with it, the drivers this computer needs are downloaded
//! too (otherwise at the first start of the new system).

use crate::common::Disk;
use crate::config::{summary_rows, Config};
use crate::disk::PartitionScheme;
use crate::drivers::{Event as Job, Found, Jobs, Network, Source};
use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use crossterm::terminal::{self, EnterAlternateScreen, LeaveAlternateScreen};
use crossterm::ExecutableCommand;
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Terminal;
use std::io;

const ACCENT: Color = Color::Rgb(0xd9, 0x48, 0x00);
const AMBER: Color = Color::Rgb(0xfb, 0xbf, 0x24);
const DANGER: Color = Color::Rgb(0xf7, 0x76, 0x8e);

type Term = Terminal<CrosstermBackend<io::Stdout>>;

/// Append a line to /tmp/zyvon-install-debug.log when ZYVON_TUI_DEBUG
/// is set (used to diagnose terminal input problems; inert otherwise).
fn tui_debug(msg: &str) {
    use std::io::Write;
    if std::env::var_os("ZYVON_TUI_DEBUG").is_none() {
        return;
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("/tmp/zyvon-install-debug.log")
    {
        let _ = writeln!(f, "{} {msg}", std::process::id());
    }
}

/// The high-level screens. Each `Settings*` screen edits one field; `Menu` is
/// the archinstall-style launcher list.
#[derive(Clone, Copy, PartialEq)]
enum Screen {
    Menu,
    Disk,
    Layout,
    Swap,
    Drivers,
    Hostname,
    Username,
    Password,
    RootPassword,
    Keymap,
    Timezone,
    Ssh,
    Internet,
    WifiPassword,
    Review,
    Done,
}

#[derive(Clone, Copy, PartialEq)]
enum MenuAction {
    Open,
    Install,
}

#[derive(Clone, Copy)]
struct MenuItem {
    label: &'static str,
    desc: &'static str,
    target: Screen,
    action: MenuAction,
}

/// Order matters — this is the visible step list.
static MENU: &[MenuItem] = &[
    MenuItem { label: "Disk", desc: "Pick the disk to install to. Its full contents will be erased.", target: Screen::Disk, action: MenuAction::Open },
    MenuItem { label: "Partitioning", desc: "UEFI/GPT (modern machines) or BIOS/MBR (legacy).", target: Screen::Layout, action: MenuAction::Open },
    MenuItem { label: "Swap", desc: "Optional auto-sized swap partition, sized from the disk.", target: Screen::Swap, action: MenuAction::Open },
    MenuItem { label: "Drivers", desc: "What this computer needs: graphics, Wi-Fi, Bluetooth, sound.", target: Screen::Drivers, action: MenuAction::Open },
    MenuItem { label: "Hostname", desc: "The machine's network name.", target: Screen::Hostname, action: MenuAction::Open },
    MenuItem { label: "Username", desc: "Primary user account (gets sudo).", target: Screen::Username, action: MenuAction::Open },
    MenuItem { label: "Password", desc: "Password for the primary user. With SSH on (Server edition) it must be your own: not zyvon, not the user name.", target: Screen::Password, action: MenuAction::Open },
    MenuItem { label: "Root password", desc: "Empty locks the root account — sudo only.", target: Screen::RootPassword, action: MenuAction::Open },
    MenuItem { label: "Keyboard", desc: "Console keymap (et, us, fi, de, …) — pick from the list or type your own.", target: Screen::Keymap, action: MenuAction::Open },
    MenuItem { label: "Timezone", desc: "System timezone — pick from common zones or type one.", target: Screen::Timezone, action: MenuAction::Open },
    MenuItem { label: "SSH", desc: "Log in to this machine over the network. Off by default, except on the Server edition.", target: Screen::Ssh, action: MenuAction::Open },
    MenuItem { label: "Internet", desc: "To download drivers now: a cable works by itself, Wi-Fi is set up here.", target: Screen::Internet, action: MenuAction::Open },
    MenuItem { label: "Review & install", desc: "Show the final configuration before anything is written.", target: Screen::Review, action: MenuAction::Open },
    MenuItem { label: "Install now", desc: "Start installing with the current settings. The target disk is erased!", target: Screen::Review, action: MenuAction::Install },
];

/// Common keymap presets (Console keymap names, e.g. /usr/share/keymaps).
const KEYMAP_PRESETS: &[&str] = &[
    "us", "et", "fi", "de", "gb", "se", "no", "dk", "fr", "es", "it", "pl", "ru", "lv", "lt",
];

/// Common timezone presets. "custom…" opens the free-text editor.
const TIMEZONE_PRESETS: &[&str] = &[
    "UTC",
    "Europe/Tallinn",
    "Europe/Helsinki",
    "Europe/Riga",
    "Europe/Vilnius",
    "Europe/Stockholm",
    "Europe/Oslo",
    "Europe/Copenhagen",
    "Europe/Berlin",
    "Europe/London",
    "Europe/Paris",
    "Europe/Warsaw",
    "Europe/Moscow",
    "Asia/Tokyo",
    "Asia/Singapore",
    "America/New_York",
    "America/Los_Angeles",
    "Australia/Sydney",
];

/// Where keyboard input is currently routed.
enum Input {
    None,
    Text(String),
}

enum Edit {
    Keep,
    Commit,
    Cancel,
}

/// State of the open text field beyond its text.
#[derive(Default)]
struct EditState {
    /// The first entry of a new password, while it is typed a second time.
    first: Option<String>,
    /// The two password entries differed.
    mismatch: bool,
    /// The last Enter was refused: the value breaks the rule shown.
    refused: bool,
}

/// What the jobs beside the screen found so far.
#[derive(Default)]
struct Live {
    /// None: still looking at the hardware.
    found: Option<Found>,
    /// None: not known yet.
    online: Option<bool>,
    has_wifi: bool,
    networks: Vec<Network>,
    net_sel: usize,
    /// "Looking for networks …", "Joining Home …": no input meanwhile.
    busy: Option<String>,
    /// The last answer from Wi-Fi, and whether it is bad news.
    said: Option<(String, bool)>,
    /// The network whose password is being typed.
    joining: String,
}

impl Live {
    fn take(&mut self, job: Job, cfg: &mut Config) {
        match job {
            Job::Hardware(found) => {
                if cfg.drivers_all {
                    cfg.drivers = found.all();
                } else if cfg.drivers_auto {
                    cfg.drivers = found.defaults();
                }
                self.found = Some(found);
            }
            Job::Online(yes) => self.online = Some(yes),
            Job::Networks(n) => {
                self.busy = None;
                if n.is_empty() {
                    self.said = Some(("no Wi-Fi network found".to_string(), true));
                }
                self.networks = n;
                self.net_sel = 0;
            }
            Job::Joined(r) => {
                self.busy = None;
                self.said = Some(match r {
                    Ok(t) => (t, false),
                    Err(t) => (t, true),
                });
            }
        }
    }

    fn look_for_networks(&mut self, jobs: &mut Jobs) {
        if self.has_wifi && self.busy.is_none() {
            self.busy = Some("Looking for Wi-Fi networks …".to_string());
            self.said = None;
            jobs.scan();
        }
    }
}

pub fn run(disks: Vec<Disk>, cfg: Config) -> io::Result<Option<Config>> {
    let mut terminal = init_terminal()?;
    let result = run_loop(&mut terminal, disks, cfg);
    cleanup_terminal(&mut terminal)?;
    result
}

fn init_terminal() -> io::Result<Term> {
    terminal::enable_raw_mode()?;
    // Enter the alternate screen buffer so the installer's UI is isolated
    // from whatever was on the terminal (fastfetch logo, MOTD, prompt).
    io::stdout().execute(EnterAlternateScreen)?;
    // Some terminals seed the alt buffer with a copy of the main screen;
    // ratatui only repaints regions it writes, so clear the whole screen
    // first or the leftover login banner bleeds through the TUI.
    io::stdout().execute(crossterm::terminal::Clear(crossterm::terminal::ClearType::All))?;
    io::stdout().execute(crossterm::cursor::MoveTo(0, 0))?;
    Terminal::new(CrosstermBackend::new(io::stdout()))
}

fn cleanup_terminal(_t: &mut Term) -> io::Result<()> {
    // Leave the alternate screen and disable raw mode in the right order so
    // the terminal is restored cleanly regardless of how the installer exits.
    let _ = io::stdout().execute(LeaveAlternateScreen);
    terminal::disable_raw_mode()?;
    Ok(())
}

fn run_loop(terminal: &mut Term, disks: Vec<Disk>, mut cfg: Config) -> io::Result<Option<Config>> {
    let mut screen = Screen::Menu;
    let mut menu_state = ListState::default();
    menu_state.select(Some(0));
    // The cursor starts on the first disk that can be installed to.
    let mut disk_sel = disks.iter().position(|d| d.usable()).unwrap_or(0);
    let mut picker_sel = 0usize;
    let mut driver_sel = 0usize;
    let mut input = Input::None;
    let mut ed = EditState::default();
    let mut progress_lines: Vec<String> = Vec::new();
    let mut frames: u64 = 0;
    // The hardware and the internet connection are looked at beside the
    // screen; the connection again and again (a cable may be plugged in).
    let mut live = Live { has_wifi: crate::drivers::has_wifi(), ..Live::default() };
    let mut jobs = Jobs::default();
    jobs.look_at_hardware();
    jobs.check_online();
    let mut asked_online = std::time::Instant::now();
    tui_debug("run_loop started");

    loop {
        for job in jobs.finished() {
            let joined = matches!(job, Job::Joined(Ok(_)));
            live.take(job, &mut cfg);
            if joined {
                jobs.check_online();
                asked_online = std::time::Instant::now();
            }
        }
        if screen != Screen::Done && asked_online.elapsed().as_secs() >= 10 {
            jobs.check_online();
            asked_online = std::time::Instant::now();
        }
        terminal.draw(|f| match screen {
            Screen::Done => draw_done(f, &progress_lines),
            _ => draw_menu(
                f, screen, &menu_state, &cfg, &disks, &input, &ed, disk_sel, picker_sel, driver_sel, &live,
            ),
        })?;
        frames += 1;

        let polled = event::poll(std::time::Duration::from_millis(60))?;
        if !polled {
            if frames.is_multiple_of(64) {
                tui_debug(&format!("heartbeat frame={frames} poll=false"));
            }
            continue;
        }
        tui_debug("poll=true");
        let ev = event::read()?;
        tui_debug(&format!("read event={ev:?}"));
        // Terminal resizes (window/SIGWINCH, serial console attach) must
        // re-flow the whole UI — otherwise lines render against the old
        // width and the output staircases diagonally.
        if let Event::Resize(w, h) = ev {
            terminal.resize(ratatui::layout::Rect::new(0, 0, w, h))?;
            continue;
        }
        let Event::Key(key) = ev else { continue };
        if key.kind != KeyEventKind::Press {
            continue;
        }

        // ── Text input routing (before generic navigation) ──
        if let Input::Text(buf) = &mut input {
            match edit_text(buf, key) {
                Edit::Keep => ed.refused = false,
                Edit::Cancel => {
                    input = Input::None;
                    ed = EditState::default();
                    screen = if screen == Screen::WifiPassword { Screen::Internet } else { Screen::Menu };
                }
                Edit::Commit if screen == Screen::WifiPassword => {
                    let password = std::mem::take(buf);
                    if (8..=64).contains(&password.len()) {
                        input = Input::None;
                        ed = EditState::default();
                        live.busy = Some(format!("Joining {} …", live.joining));
                        live.said = None;
                        jobs.join(live.joining.clone(), password);
                        screen = Screen::Internet;
                    } else {
                        ed.refused = true;
                    }
                }
                Edit::Commit => {
                    if commit_text(screen, buf, &mut cfg, &mut ed) {
                        input = Input::None;
                        ed = EditState::default();
                        screen = Screen::Menu;
                    }
                }
            }
            continue;
        }

        // ── Generic navigation ──
        match screen {
            Screen::Menu => match key.code {
                KeyCode::Char('q') => return Ok(None),
                KeyCode::Esc => continue,
                KeyCode::Up | KeyCode::Char('k') => menu_prev(&mut menu_state, MENU.len()),
                KeyCode::Down | KeyCode::Char('j') => menu_next(&mut menu_state, MENU.len()),
                KeyCode::Char(c) if c.is_ascii_digit() => {
                    // Number keys jump straight to a step (archinstall-style).
                    let idx = if c == '0' { 9 } else { (c as u8 - b'1') as usize };
                    if idx < MENU.len() {
                        menu_state.select(Some(idx));
                    }
                }
                KeyCode::Enter => {
                    let item = MENU[menu_state.selected().unwrap_or(0)];
                    if item.action == MenuAction::Install {
                        if cfg.disk.is_empty() {
                            screen = Screen::Disk; // no disk chosen yet — go pick one
                        } else if password_blocks_install(&cfg) {
                            screen = Screen::Password; // SSH is on: set your own first
                        } else if needs_review(&disks, &cfg.disk) {
                            // Data on the disk, or more than one disk to pick
                            // from: show what gets erased first.
                            screen = Screen::Review;
                        } else {
                            start_install(terminal, &mut cfg, &mut progress_lines);
                            screen = Screen::Done;
                        }
                    } else {
                        screen = item.target;
                        input = editor_for(screen, &cfg);
                        picker_sel = picker_start(screen, &cfg);
                        if screen == Screen::Internet && live.networks.is_empty() {
                            live.look_for_networks(&mut jobs);
                        }
                    }
                }
                _ => {}
            },
            Screen::Disk => match key.code {
                KeyCode::Char('q') => return Ok(None),
                KeyCode::Esc | KeyCode::Char('h') | KeyCode::Left => screen = Screen::Menu,
                KeyCode::Up | KeyCode::Char('k') => {
                    disk_sel = disk_sel.saturating_sub(1);
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if disk_sel + 1 < disks.len() {
                        disk_sel += 1;
                    }
                }
                KeyCode::Enter => {
                    // A disk in use (the live medium, mounted, …) cannot be
                    // chosen; the screen says why.
                    if let Some(d) = disks.get(disk_sel).filter(|d| d.usable()) {
                        cfg.disk = d.name.clone();
                        cfg.disk_info = d.describe();
                        screen = Screen::Menu;
                    }
                }
                _ => {}
            },
            Screen::Layout => match key.code {
                KeyCode::Char('q') => return Ok(None),
                KeyCode::Esc | KeyCode::Char('h') | KeyCode::Left => screen = Screen::Menu,
                KeyCode::Up | KeyCode::Down | KeyCode::Char('j') | KeyCode::Char('k') => {
                    cfg.layout = match cfg.layout {
                        PartitionScheme::Efi => PartitionScheme::Bios,
                        PartitionScheme::Bios => PartitionScheme::Efi,
                    };
                }
                KeyCode::Char('e') => cfg.layout = PartitionScheme::Efi,
                KeyCode::Char('b') => cfg.layout = PartitionScheme::Bios,
                KeyCode::Enter => screen = Screen::Menu,
                _ => {}
            },
            Screen::Swap => match key.code {
                KeyCode::Char('q') => return Ok(None),
                KeyCode::Esc | KeyCode::Char('h') | KeyCode::Left => screen = Screen::Menu,
                KeyCode::Up | KeyCode::Down | KeyCode::Char('j') | KeyCode::Char('k')
                | KeyCode::Char(' ') => cfg.swap = !cfg.swap,
                KeyCode::Char('y') => cfg.swap = true,
                KeyCode::Char('n') => cfg.swap = false,
                KeyCode::Enter => screen = Screen::Menu,
                _ => {}
            },
            Screen::Ssh => match key.code {
                KeyCode::Char('q') => return Ok(None),
                KeyCode::Esc | KeyCode::Char('h') | KeyCode::Left => screen = Screen::Menu,
                KeyCode::Up | KeyCode::Down | KeyCode::Char('j') | KeyCode::Char('k')
                | KeyCode::Char(' ') => cfg.ssh = !cfg.ssh,
                KeyCode::Char('y') => cfg.ssh = true,
                KeyCode::Char('n') => cfg.ssh = false,
                KeyCode::Enter => {
                    // SSH on needs a password of your own: ask for it now.
                    screen = if password_blocks_install(&cfg) { Screen::Password } else { Screen::Menu };
                }
                _ => {}
            },
            Screen::Drivers => {
                let choices = live.found.as_ref().map(|f| f.choices.as_slice()).unwrap_or(&[]);
                let mut set = |on: Option<bool>| {
                    if let Some(c) = choices.get(driver_sel) {
                        let has = cfg.drivers.contains(&c.key);
                        cfg.drivers.retain(|d| *d != c.key);
                        if on.unwrap_or(!has) {
                            cfg.drivers.push(c.key.clone());
                        }
                        cfg.drivers_auto = false;
                        cfg.drivers_all = false;
                    }
                };
                match key.code {
                    KeyCode::Char('q') => return Ok(None),
                    KeyCode::Esc | KeyCode::Enter | KeyCode::Char('h') | KeyCode::Left => screen = Screen::Menu,
                    KeyCode::Up | KeyCode::Char('k') => driver_sel = driver_sel.saturating_sub(1),
                    KeyCode::Down | KeyCode::Char('j') => {
                        driver_sel = (driver_sel + 1).min(choices.len().saturating_sub(1));
                    }
                    KeyCode::Char(' ') => set(None),
                    KeyCode::Char('y') => set(Some(true)),
                    KeyCode::Char('n') => set(Some(false)),
                    KeyCode::Char('w') => {
                        screen = Screen::Internet;
                        live.look_for_networks(&mut jobs);
                    }
                    _ => {}
                }
            }
            Screen::Internet => match key.code {
                KeyCode::Char('q') => return Ok(None),
                KeyCode::Esc | KeyCode::Char('h') | KeyCode::Left => screen = Screen::Menu,
                _ if live.busy.is_some() => {}
                KeyCode::Up | KeyCode::Char('k') => live.net_sel = live.net_sel.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') => {
                    live.net_sel = (live.net_sel + 1).min(live.networks.len().saturating_sub(1));
                }
                KeyCode::Char('r') => live.look_for_networks(&mut jobs),
                KeyCode::Enter => match live.networks.get(live.net_sel).cloned() {
                    None => screen = Screen::Menu,
                    Some(n) if n.security == "enterprise" => {
                        live.said = Some((format!("{} asks for a company login: not possible here", n.name), true));
                    }
                    Some(n) if n.security == "open" => {
                        live.busy = Some(format!("Joining {} …", n.name));
                        live.said = None;
                        jobs.join(n.name, String::new());
                    }
                    Some(n) => {
                        live.joining = n.name;
                        input = Input::Text(String::new());
                        screen = Screen::WifiPassword;
                    }
                },
                _ => {}
            },
            // (Always in its editor.)
            Screen::WifiPassword => screen = Screen::Internet,
            Screen::Hostname
            | Screen::Username
            | Screen::Password
            | Screen::RootPassword => match key.code {
                // (These screens normally open straight into the editor.)
                KeyCode::Esc | KeyCode::Left => screen = Screen::Menu,
                KeyCode::Enter => input = editor_for(screen, &cfg),
                KeyCode::Char(c) => {
                    let mut buf = match editor_for(screen, &cfg) {
                        Input::Text(b) => b,
                        Input::None => String::new(),
                    };
                    buf.push(c);
                    input = Input::Text(buf);
                }
                _ => {}
            },
            Screen::Keymap => {
                match key.code {
                    KeyCode::Char('q') => return Ok(None),
                    KeyCode::Esc | KeyCode::Char('h') | KeyCode::Left => screen = Screen::Menu,
                    KeyCode::Up | KeyCode::Char('k') => picker_sel = picker_sel.saturating_sub(1),
                    KeyCode::Down | KeyCode::Char('j') => {
                        if picker_sel < KEYMAP_PRESETS.len() {
                            picker_sel += 1;
                        }
                    }
                    KeyCode::Enter => {
                        if picker_sel < KEYMAP_PRESETS.len() {
                            cfg.keymap = KEYMAP_PRESETS[picker_sel].to_string();
                            screen = Screen::Menu;
                        } else {
                            // "custom…" — open the free-text editor.
                            input = Input::Text(cfg.keymap.clone());
                        }
                    }
                    KeyCode::Char(c) => {
                        // Typing anything starts a custom value.
                        input = Input::Text(c.to_string());
                    }
                    _ => {}
                }
            }
            Screen::Timezone => {
                match key.code {
                    KeyCode::Char('q') => return Ok(None),
                    KeyCode::Esc | KeyCode::Char('h') | KeyCode::Left => screen = Screen::Menu,
                    KeyCode::Up | KeyCode::Char('k') => picker_sel = picker_sel.saturating_sub(1),
                    KeyCode::Down | KeyCode::Char('j') => {
                        if picker_sel < TIMEZONE_PRESETS.len() {
                            picker_sel += 1;
                        }
                    }
                    KeyCode::Enter => {
                        if picker_sel < TIMEZONE_PRESETS.len() {
                            cfg.timezone = TIMEZONE_PRESETS[picker_sel].to_string();
                            screen = Screen::Menu;
                        } else {
                            input = Input::Text(cfg.timezone.clone());
                        }
                    }
                    KeyCode::Char(c) => {
                        input = Input::Text(c.to_string());
                    }
                    _ => {}
                }
            }
            Screen::Review => match key.code {
                KeyCode::Char('q') => return Ok(None),
                KeyCode::Char('n') | KeyCode::Esc | KeyCode::Char('h') | KeyCode::Left => {
                    screen = Screen::Menu;
                }
                KeyCode::Enter | KeyCode::Char('y') => {
                    if cfg.disk.is_empty() {
                        screen = Screen::Disk; // nothing chosen yet
                    } else if password_blocks_install(&cfg) {
                        screen = Screen::Password; // SSH is on: set your own first
                    } else {
                        start_install(terminal, &mut cfg, &mut progress_lines);
                        screen = Screen::Done;
                    }
                }
                _ => {}
            },
            Screen::Done => match key.code {
                KeyCode::Enter | KeyCode::Esc | KeyCode::Char('q') => return Ok(Some(cfg)),
                _ => {}
            },
        }
    }
}

/// "Install now" starts at once only on a machine with one usable disk
/// that holds nothing; otherwise the review screen shows the disk first.
fn needs_review(disks: &[Disk], chosen: &str) -> bool {
    let usable = disks.iter().filter(|d| d.usable()).count();
    let blank = disks
        .iter()
        .any(|d| d.name == chosen && d.contents == "no partitions");
    usable != 1 || !blank
}

/// Text screens open straight into their editor: names with the current
/// value to change, passwords empty (never shown, never appended to).
fn editor_for(screen: Screen, cfg: &Config) -> Input {
    match screen {
        Screen::Hostname => Input::Text(cfg.hostname.clone()),
        Screen::Username => Input::Text(cfg.username.clone()),
        Screen::Password | Screen::RootPassword => Input::Text(String::new()),
        _ => Input::None,
    }
}

/// The keymap and time zone lists open on the current value ("custom…"
/// when it is not in the list).
fn picker_start(screen: Screen, cfg: &Config) -> usize {
    let (presets, current) = match screen {
        Screen::Keymap => (KEYMAP_PRESETS, cfg.keymap.as_str()),
        Screen::Timezone => (TIMEZONE_PRESETS, cfg.timezone.as_str()),
        _ => return 0,
    };
    presets.iter().position(|p| *p == current).unwrap_or(presets.len())
}

/// Take the text typed on a settings screen. Returns false while the field
/// stays open: the value breaks the screen's rule, or a new password still
/// has to be typed a second time.
fn commit_text(screen: Screen, buf: &mut String, cfg: &mut Config, ed: &mut EditState) -> bool {
    use crate::install::{timezone_exists, valid_hostname, valid_keymap, valid_username};
    if matches!(screen, Screen::Password | Screen::RootPassword) {
        // Passwords are taken as typed (no trimming) and typed twice.
        let typed = std::mem::take(buf);
        return match ed.first.take() {
            None if typed.is_empty() => {
                // Nothing typed: the user password stays as it is; an empty
                // root password leaves root login disabled.
                if screen == Screen::RootPassword {
                    cfg.root_password.clear();
                }
                true
            }
            None => {
                ed.first = Some(typed);
                ed.mismatch = false;
                false
            }
            Some(first) if first == typed => {
                if screen == Screen::Password {
                    cfg.password = typed;
                } else {
                    cfg.root_password = typed;
                }
                true
            }
            Some(_) => {
                ed.mismatch = true;
                false
            }
        };
    }
    let v = buf.trim().to_string();
    let ok = match screen {
        Screen::Hostname => valid_hostname(&v),
        Screen::Username => valid_username(&v),
        Screen::Keymap => v.is_empty() || valid_keymap(&v.to_ascii_lowercase()),
        Screen::Timezone => v.is_empty() || timezone_exists(std::path::Path::new("/"), &v),
        _ => true,
    };
    if !ok {
        ed.refused = true;
        return false;
    }
    match screen {
        Screen::Hostname => cfg.hostname = v,
        Screen::Username => cfg.username = v,
        Screen::Keymap if !v.is_empty() => cfg.keymap = v.to_ascii_lowercase(),
        Screen::Timezone if !v.is_empty() => cfg.timezone = v,
        _ => {}
    }
    true
}

/// The rule shown under a text field, and whether to show it as an error.
fn field_hint(screen: Screen, ed: &EditState) -> Option<(&'static str, bool)> {
    match screen {
        Screen::Username => Some(("lowercase letters, digits, _ or -, starting with a letter", ed.refused)),
        Screen::Hostname => Some(("letters, digits and -, at most 63 characters", ed.refused)),
        Screen::Keymap => Some(("a keymap name such as us, de, fi or et", ed.refused)),
        Screen::Timezone => Some(("a time zone such as Europe/Tallinn or UTC", ed.refused)),
        Screen::WifiPassword => Some(("8 to 63 characters, as on the router", ed.refused)),
        Screen::Password | Screen::RootPassword if ed.mismatch => {
            Some(("the two entries did not match: type the password again", true))
        }
        Screen::Password if ed.first.is_none() => {
            Some(("Enter with nothing typed keeps the current password", false))
        }
        Screen::RootPassword if ed.first.is_none() => {
            Some(("Enter with nothing typed leaves root login disabled", false))
        }
        _ => None,
    }
}

/// SSH will be on and the password is one anyone can guess: the install
/// does not start, the Password step opens instead.
fn password_blocks_install(cfg: &Config) -> bool {
    cfg.ssh && crate::install::weak_password(&cfg.password, &cfg.username).is_some()
}

fn current_value(screen: Screen, cfg: &Config) -> String {
    match screen {
        Screen::Hostname => cfg.hostname.clone(),
        Screen::Username => cfg.username.clone(),
        Screen::Password => cfg.password.clone(),
        Screen::RootPassword => cfg.root_password.clone(),
        Screen::Keymap => cfg.keymap.clone(),
        Screen::Timezone => cfg.timezone.clone(),
        _ => String::new(),
    }
}

/// Run the install with live progress rendering: draws the progress screen
/// immediately, then re-renders after every step callback.
fn start_install(terminal: &mut Term, cfg: &mut Config, lines: &mut Vec<String>) {
    let opts = crate::install::InstallOptions {
        disk: cfg.disk.clone(),
        layout: cfg.layout,
        swap: cfg.swap,
        hostname: cfg.hostname.clone(),
        username: cfg.username.clone(),
        password: cfg.password.clone(),
        root_password: cfg.root_password.clone(),
        keymap: cfg.keymap.clone(),
        timezone: cfg.timezone.clone(),
        site_url: cfg.site_url.clone(),
        version: crate::common::distro_version(),
        drivers: cfg.drivers.clone(),
        ssh: cfg.ssh,
    };
    let _ = terminal.draw(|f| draw_progress(f, lines));
    let mut updating = false;
    let result = crate::install::run_install(&opts, |step| {
        // "\r…": how far the step before is, on one line that changes.
        let update = step.strip_prefix('\r');
        if update.is_some() && updating {
            lines.pop();
        }
        lines.push(update.map(|u| format!("  {u}")).unwrap_or_else(|| step.to_string()));
        updating = update.is_some();
        let _ = terminal.draw(|f| draw_progress(f, lines));
    });
    match result {
        Ok(_) => {
            lines.push("✓ Done. Remove the install medium and reboot.".to_string());
            cfg.installed = true;
        }
        Err(e) => {
            lines.push(format!("✗ ERROR: {e}"));
            cfg.install_error = Some(e.to_string());
        }
    }
    // Keys pressed while it ran must not dismiss the result unread.
    drain_input();
}

fn drain_input() {
    while event::poll(std::time::Duration::ZERO).unwrap_or(false) {
        if event::read().is_err() {
            break;
        }
    }
}

fn menu_next(s: &mut ListState, len: usize) {
    if len == 0 {
        return;
    }
    let i = s.selected().map(|i| (i + 1).min(len - 1)).unwrap_or(0);
    s.select(Some(i));
}

fn menu_prev(s: &mut ListState, len: usize) {
    if len == 0 {
        return;
    }
    let i = s.selected().map(|i| i.saturating_sub(1)).unwrap_or(0);
    s.select(Some(i));
}

// ── Drawing ──────────────────────────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
fn draw_menu(
    f: &mut ratatui::Frame,
    screen: Screen,
    menu_state: &ListState,
    cfg: &Config,
    disks: &[Disk],
    input: &Input,
    ed: &EditState,
    disk_sel: usize,
    picker_sel: usize,
    driver_sel: usize,
    live: &Live,
) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(0), Constraint::Length(3)])
        .split(f.area());

    let version = crate::common::distro_version();
    let title = Paragraph::new(Line::from(vec![
        Span::styled(
            format!("zyvon OS {version} — Installer"),
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        ),
        Span::raw("   "),
        Span::styled("guided · works without internet too", Style::default().fg(Color::Gray)),
    ]));
    f.render_widget(title, chunks[0]);

    match screen {
        Screen::Menu => draw_menu_list(f, chunks[1], menu_state, cfg),
        Screen::Disk => draw_disk_select(f, chunks[1], disks, cfg, disk_sel),
        Screen::Layout => draw_layout(f, chunks[1], cfg),
        Screen::Swap => draw_swap(f, chunks[1], cfg),
        Screen::Ssh => draw_ssh(f, chunks[1], cfg),
        Screen::Drivers => draw_drivers(f, chunks[1], cfg, live, driver_sel),
        Screen::Internet => draw_internet(f, chunks[1], live),
        Screen::WifiPassword => {
            draw_text_prompt(f, chunks[1], screen, &format!("Password for {}", live.joining), cfg, input, ed)
        }
        Screen::Hostname => draw_text_prompt(f, chunks[1], screen, "Hostname", cfg, input, ed),
        Screen::Username => draw_text_prompt(f, chunks[1], screen, "Username", cfg, input, ed),
        Screen::Password => draw_text_prompt(f, chunks[1], screen, "Password", cfg, input, ed),
        Screen::RootPassword => draw_text_prompt(
            f,
            chunks[1],
            screen,
            "Root password (empty = root login disabled)",
            cfg,
            input,
            ed,
        ),
        Screen::Keymap => {
            if matches!(input, Input::Text(_)) {
                draw_text_prompt(f, chunks[1], screen, "Console keymap (et, us, fi, …)", cfg, input, ed)
            } else {
                draw_picker(
                    f,
                    chunks[1],
                    " Console keymap ",
                    KEYMAP_PRESETS,
                    cfg.keymap.clone(),
                    picker_sel,
                )
            }
        }
        Screen::Timezone => {
            if matches!(input, Input::Text(_)) {
                draw_text_prompt(f, chunks[1], screen, "Timezone (e.g. Europe/Tallinn)", cfg, input, ed)
            } else {
                draw_picker(
                    f,
                    chunks[1],
                    " System timezone ",
                    TIMEZONE_PRESETS,
                    cfg.timezone.clone(),
                    picker_sel,
                )
            }
        }
        Screen::Review => draw_review(f, chunks[1], cfg, live),
        _ => {}
    }

    f.render_widget(Paragraph::new(footer_hint(screen)), chunks[2]);
}

fn footer_hint(screen: Screen) -> Line<'static> {
    match screen {
        Screen::Menu => Line::from(vec![
            key("↑/↓"), Span::raw(" navigate   "), key("Enter"), Span::raw(" open   "),
            key("q"), Span::raw(" quit"),
        ]),
        Screen::Disk => Line::from(vec![
            key("↑/↓"), Span::raw(" select   "), key("Enter"), Span::raw(" choose (disk gets ERASED)   "),
            key("h"), Span::raw(" back"),
        ]),
        Screen::Layout => Line::from(vec![
            key("↑/↓"), Span::raw(" toggle   "), key("e"), Span::raw(" EFI   "),
            key("b"), Span::raw(" BIOS   "), key("Enter"), Span::raw(" confirm"),
        ]),
        Screen::Swap | Screen::Ssh => Line::from(vec![
            key("y/n"), Span::raw(" on/off   "), key("Enter"), Span::raw(" confirm"),
        ]),
        Screen::Drivers => Line::from(vec![
            key("↑/↓"), Span::raw(" select   "), key("Space"), Span::raw(" on/off   "),
            key("w"), Span::raw(" Wi-Fi   "), key("Enter"), Span::raw(" confirm"),
        ]),
        Screen::Internet => Line::from(vec![
            key("↑/↓"), Span::raw(" select   "), key("Enter"), Span::raw(" join   "),
            key("r"), Span::raw(" look again   "), key("Esc"), Span::raw(" back"),
        ]),
        Screen::Hostname | Screen::Username | Screen::Password | Screen::RootPassword | Screen::WifiPassword => {
            Line::from(vec![
                Span::raw("start typing   "),
                key("Enter"),
                Span::raw(" confirm   "),
                key("Esc"),
                Span::raw(" cancel"),
            ])
        }
        Screen::Keymap | Screen::Timezone => Line::from(vec![
            key("↑/↓"), Span::raw(" select   "), key("Enter"), Span::raw(" choose   "),
            Span::raw("type = custom   "), key("h"), Span::raw(" back"),
        ]),
        Screen::Review => Line::from(vec![
            key("Enter"), Span::raw(" install   "), key("n"), Span::raw(" back"),
        ]),
        Screen::Done => Line::from(vec![
            key("Enter"), Span::raw(" exit"),
        ]),
    }
}

fn key(s: &'static str) -> Span<'static> {
    Span::styled(s, Style::default().fg(ACCENT))
}

fn list_block(title: &'static str) -> Block<'static> {
    Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(Style::default().fg(ACCENT))
}

fn draw_menu_list(f: &mut ratatui::Frame, area: Rect, state: &ListState, cfg: &Config) {
    let chunks = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(area);

    // Left: the numbered step list (archinstall-style).
    let items: Vec<ListItem> = MENU
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let num = if i == MENU.len() - 1 {
                "▶".to_string()
            } else {
                format!("{:>2}", i + 1)
            };
            let style = if m.action == MenuAction::Install {
                Style::default().fg(AMBER).add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            ListItem::new(Line::from(vec![Span::styled(
                format!(" {num}  {}", m.label),
                style,
            )]))
        })
        .collect();
    let list = List::new(items)
        .block(list_block(" Steps (type a number to jump) "))
        .highlight_style(Style::default().bg(ACCENT).fg(Color::Black))
        .highlight_symbol("▶ ");
    let mut st = state.clone();
    f.render_stateful_widget(list, chunks[0], &mut st);

    // Right: description of the highlighted step + live config summary.
    let right = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(4), Constraint::Min(0)])
        .split(chunks[1]);
    let sel = state.selected().unwrap_or(0).min(MENU.len() - 1);
    let desc = Paragraph::new(Line::from(vec![
        Span::styled(MENU[sel].label, Style::default().fg(AMBER).add_modifier(Modifier::BOLD)),
        Span::raw(" — "),
        Span::raw(MENU[sel].desc),
    ]))
    .block(list_block(" What is this? "))
    .wrap(Wrap { trim: true });
    f.render_widget(desc, right[0]);

    let rows = summary_rows(cfg);
    let text: Vec<Line> = rows
        .iter()
        .map(|(k, v)| {
            Line::from(vec![
                Span::styled(format!("{:<14}", k), Style::default().fg(AMBER).add_modifier(Modifier::BOLD)),
                Span::raw(v.as_str()),
            ])
        })
        .collect();
    let summary = Paragraph::new(text)
        .block(list_block(" Current configuration "))
        .wrap(Wrap { trim: true });
    f.render_widget(summary, right[1]);
}

/// A scrollable preset list with a "custom…" entry at the bottom.
fn draw_picker(
    f: &mut ratatui::Frame,
    area: Rect,
    title: &'static str,
    presets: &[&str],
    current: String,
    sel: usize,
) {
    let mut items: Vec<ListItem> = presets
        .iter()
        .map(|p| {
            let mark = if *p == current.as_str() { "  ●" } else { "" };
            ListItem::new(Line::from(Span::raw(format!("  {:<22} {}", p, mark))))
        })
        .collect();
    items.push(ListItem::new(Line::from(vec![
        Span::styled("  custom…", Style::default().fg(Color::Gray)),
        Span::raw("   (type your own value)"),
    ])));
    let list = List::new(items)
        .block(list_block(title))
        .highlight_style(Style::default().bg(ACCENT).fg(Color::Black))
        .highlight_symbol("▶ ");
    let mut state = ListState::default();
    state.select(Some(sel.min(presets.len())));
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(0), Constraint::Length(1)])
        .split(area);
    f.render_stateful_widget(list, chunks[0], &mut state);
    f.render_widget(
        Paragraph::new(Span::styled(
            " type any character to enter a custom value",
            Style::default().fg(Color::Gray),
        )),
        chunks[1],
    );
}

fn draw_disk_select(f: &mut ratatui::Frame, area: Rect, disks: &[Disk], cfg: &Config, sel: usize) {
    let items: Vec<ListItem> = disks
        .iter()
        .map(|d| {
            let chosen = if d.name == cfg.disk { "  ●" } else { "" };
            let label = format!("{:<10} {:>9}  {}{}", d.name, d.size_human(), d.kind(), chosen);
            match &d.unusable {
                None => ListItem::new(Line::from(Span::raw(label))),
                // Short here ("in use"); the line below the list says why.
                Some(why) => ListItem::new(Line::from(vec![
                    Span::styled(label, Style::default().fg(Color::DarkGray)),
                    Span::styled(format!("  [{}]", why.split(':').next().unwrap_or(why)), Style::default().fg(DANGER)),
                ])),
            }
        })
        .collect();

    // The highlighted disk: what is on it, and whether it can be chosen.
    let sel = sel.min(disks.len().saturating_sub(1));
    let (detail, warning) = match disks.get(sel) {
        None => (String::new(), "No disks found.".to_string()),
        Some(d) => match &d.unusable {
            Some(why) => (
                format!(" {}: {}", d.name, d.contents),
                format!(" Cannot install to {}: {why}.", d.name),
            ),
            None => (
                format!(" {}: {}", d.name, d.contents),
                format!(" WARNING: everything on {} is erased.", d.name),
            ),
        },
    };

    let list = List::new(items)
        .block(list_block(" Select target disk "))
        .highlight_style(Style::default().bg(ACCENT).fg(Color::Black))
        .highlight_symbol("▶ ");
    let mut state = ListState::default();
    state.select(Some(sel));

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(3), Constraint::Length(2)])
        .split(area);
    f.render_stateful_widget(list, chunks[0], &mut state);
    f.render_widget(
        Paragraph::new(vec![
            Line::from(Span::raw(detail)),
            Line::from(Span::styled(warning, Style::default().fg(DANGER))),
        ]),
        chunks[1],
    );
}

fn draw_layout(f: &mut ratatui::Frame, area: Rect, cfg: &Config) {
    let efi = cfg.layout == PartitionScheme::Efi;
    let (efi, bios) = (mark(efi), mark(!efi));
    let text = vec![
        Line::from(format!(" {efi} UEFI  (GPT — ESP + root)")),
        Line::from(format!(" {bios} BIOS  (MBR — single root)")),
        Line::from(""),
        Line::from("UEFI is the modern default; pick BIOS only for legacy machines."),
    ];
    f.render_widget(Paragraph::new(text).block(list_block(" Partitioning scheme ")), area);
}

fn draw_swap(f: &mut ratatui::Frame, area: Rect, cfg: &Config) {
    let mark = mark(cfg.swap);
    let text = vec![
        Line::from(format!(" {mark} Create a swap partition (auto-sized)")),
        Line::from(""),
        Line::from("Swap lets the kernel page to disk when RAM runs low."),
        Line::from("Recommended for small servers."),
    ];
    f.render_widget(Paragraph::new(text).block(list_block(" Swap ")), area);
}

fn draw_ssh(f: &mut ratatui::Frame, area: Rect, cfg: &Config) {
    let mark = mark(cfg.ssh);
    let mut text = vec![
        Line::from(format!(" {mark} SSH on: log in over the network (ssh {}@{})", cfg.username, cfg.hostname)),
        Line::from(""),
    ];
    if !cfg.ssh {
        text.push(Line::from(" Leave it off if you only use this computer directly."));
        text.push(Line::from(" To turn it on later: sudo systemctl enable --now ssh"));
    } else {
        let weak = password_blocks_install(cfg);
        text.push(Line::from(Span::styled(
            " Needs a password of your own (not zyvon, not the user name).",
            Style::default().fg(if weak { Color::Red } else { Color::Gray }),
        )));
    }
    f.render_widget(
        Paragraph::new(text).block(list_block(" SSH ")).wrap(Wrap { trim: false }),
        area,
    );
}

/// On or off. Not ● and ○: the console has 256 or 512 glyphs, and both came
/// out as the same small dot there.
fn mark(on: bool) -> &'static str {
    if on { "[x]" } else { "[ ]" }
}

/// `s` in exactly `width` columns ("…" when it was longer).
fn fit(s: &str, width: usize) -> String {
    if s.chars().count() <= width {
        format!("{s:<width$}")
    } else {
        s.chars().take(width.saturating_sub(1)).chain(['…']).collect()
    }
}

/// The connection in one line, and whether it is there.
fn internet_line(live: &Live) -> (String, Color) {
    match live.online {
        Some(true) => ("Internet: connected".to_string(), Color::Green),
        Some(false) if live.has_wifi => ("Internet: none yet. Plug in a cable, or press w for Wi-Fi".to_string(), AMBER),
        Some(false) => ("Internet: none yet. Plug in a cable".to_string(), AMBER),
        None => ("Internet: checking …".to_string(), Color::Gray),
    }
}

fn draw_drivers(f: &mut ratatui::Frame, area: Rect, cfg: &Config, live: &Live, sel: usize) {
    let gray = Style::default().fg(Color::Gray);
    let mut lines: Vec<Line> = Vec::new();
    let Some(found) = &live.found else {
        lines.push(Line::from(Span::styled(" Looking at this computer …", gray)));
        f.render_widget(Paragraph::new(lines).block(list_block(" Drivers for this computer ")), area);
        return;
    };
    // cursor, mark, label, device, where it comes from
    let detail_width = usize::from(area.width).saturating_sub(2 + 6 + 17 + 18);
    for r in &found.ready {
        lines.push(Line::from(vec![
            Span::styled("   ✓  ", Style::default().fg(Color::Green)),
            Span::raw(fit("Graphics", 17)),
            Span::raw(fit(r, detail_width)),
            Span::styled(" ready", gray),
        ]));
    }
    for (i, c) in found.choices.iter().enumerate() {
        let on = cfg.drivers.contains(&c.key);
        let from = match c.source {
            Source::Medium => "on the medium".to_string(),
            Source::Download(Some(mb)) => format!("download {mb} MB"),
            Source::Download(None) => "download".to_string(),
        };
        let row = if i == sel { Style::default().fg(AMBER) } else { Style::default() };
        lines.push(Line::from(vec![
            Span::styled(if i == sel { "▶ " } else { "  " }, row),
            Span::styled(format!("{} ", mark(on)), row),
            Span::styled(fit(&c.label, 17), row.add_modifier(Modifier::BOLD)),
            Span::styled(fit(&c.detail, detail_width), row),
            Span::styled(format!(" {from}"), gray),
        ]));
    }
    lines.push(Line::from(""));
    if let Some(c) = found.choices.get(sel) {
        lines.push(Line::from(format!(" {}: {}", c.label, c.about())));
        lines.push(Line::from(""));
    }
    let (text, color) = internet_line(live);
    lines.push(Line::from(Span::styled(format!(" {text}"), Style::default().fg(color))));
    let downloads = found.choices.iter().any(|c| c.source != Source::Medium && cfg.drivers.contains(&c.key));
    if downloads && live.online == Some(false) {
        lines.push(Line::from(" Downloads then wait for the new system's first start with internet."));
    }
    lines.push(Line::from(Span::styled(" Later, on the new system: zyvon-driver", gray)));
    f.render_widget(Paragraph::new(lines).block(list_block(" Drivers for this computer ")), area);
}

fn draw_internet(f: &mut ratatui::Frame, area: Rect, live: &Live) {
    let gray = Style::default().fg(Color::Gray);
    let (text, color) = match live.online {
        Some(true) => ("Connected: drivers are downloaded during the installation.", Color::Green),
        Some(false) => ("Not connected. A network cable works by itself.", AMBER),
        None => ("Checking the connection …", Color::Gray),
    };
    let mut lines = vec![Line::from(Span::styled(format!(" {text}"), Style::default().fg(color))), Line::from("")];
    if !live.has_wifi {
        lines.push(Line::from(Span::styled(" No Wi-Fi here (no card found, or this edition has no Wi-Fi tools).", gray)));
    }
    // The list scrolls so that the chosen network stays in view.
    let room = usize::from(area.height).saturating_sub(7).max(1);
    let first = live.net_sel.saturating_sub(room - 1);
    for (i, n) in live.networks.iter().enumerate().skip(first).take(room) {
        let bars = match n.signal {
            75.. => "####",
            50.. => "###.",
            25.. => "##..",
            _ => "#...",
        };
        let note = match n.security.as_str() {
            "open" => "  no password",
            "enterprise" => "  company login",
            _ => "",
        };
        let row = if i == live.net_sel { Style::default().fg(AMBER) } else { Style::default() };
        lines.push(Line::from(vec![
            Span::styled(format!("{} {bars}  {}", if i == live.net_sel { "▶" } else { " " }, sanitize_line(&n.name)), row),
            Span::styled(note, gray),
        ]));
    }
    if let Some(b) = &live.busy {
        lines.push(Line::from(Span::styled(format!(" {b}"), Style::default().fg(AMBER))));
    }
    if let Some((t, bad)) = &live.said {
        lines.push(Line::from(Span::styled(
            format!(" {}", sanitize_line(t)),
            Style::default().fg(if *bad { DANGER } else { Color::Green }),
        )));
    }
    f.render_widget(Paragraph::new(lines).block(list_block(" Internet ")), area);
}

fn draw_text_prompt(
    f: &mut ratatui::Frame,
    area: Rect,
    screen: Screen,
    label: &str,
    cfg: &Config,
    input: &Input,
    ed: &EditState,
) {
    let (buf, editing) = match input {
        Input::Text(b) => (b.clone(), true),
        Input::None => (current_value(screen, cfg), false),
    };
    // With SSH on, the Password step says what is not allowed (red while
    // the password would be refused).
    let ssh_pw_hint = (matches!(screen, Screen::Password) && cfg.ssh).then(|| {
        let candidate = if editing && !buf.is_empty() { buf.as_str() } else { cfg.password.as_str() };
        crate::install::weak_password(candidate, &cfg.username).is_some()
    });
    let password = matches!(screen, Screen::Password | Screen::RootPassword | Screen::WifiPassword);
    let label = if password && ed.first.is_some() {
        format!("{label}: type it again")
    } else {
        label.to_string()
    };
    let shown = if password { "*".repeat(buf.chars().count()) } else { buf.clone() };
    let mut text = vec![
        Line::from(Span::styled(format!(" {label}"), Style::default().fg(AMBER).add_modifier(Modifier::BOLD))),
        Line::from(""),
        Line::from(Span::styled(format!("  {shown}{}", if editing { "▌" } else { "" }), Style::default().fg(Color::White))),
        Line::from(""),
        Line::from(Span::styled("  Enter to confirm, Esc to cancel", Style::default().fg(Color::Gray))),
    ];
    if password && !editing && !buf.is_empty() {
        text[2] = Line::from(Span::styled("  •••••••• (set)", Style::default().fg(Color::Green)));
    }
    if editing && let Some((hint, bad)) = field_hint(screen, ed) {
        text.push(Line::from(""));
        text.push(Line::from(Span::styled(
            format!("  {hint}"),
            Style::default().fg(if bad { Color::Red } else { Color::Gray }),
        )));
    }
    if let Some(weak) = ssh_pw_hint {
        text.push(Line::from(""));
        text.push(Line::from(Span::styled(
            "  SSH is on: use your own password (not zyvon, not the user name)",
            Style::default().fg(if weak { Color::Red } else { Color::Gray }),
        )));
    }
    f.render_widget(
        Paragraph::new(text).block(list_block(" Settings ")).wrap(Wrap { trim: false }),
        area,
    );
}

fn draw_review(f: &mut ratatui::Frame, area: Rect, cfg: &Config, live: &Live) {
    let rows = summary_rows(cfg);
    let mut text: Vec<Line> = rows
        .iter()
        .map(|(k, v)| {
            Line::from(vec![
                Span::styled(format!(" {:<14}", k), Style::default().fg(AMBER).add_modifier(Modifier::BOLD)),
                Span::raw(v.as_str()),
            ])
        })
        .collect();
    let waits: Vec<&str> = live
        .found
        .iter()
        .flat_map(|f| &f.choices)
        .filter(|c| c.source != Source::Medium && cfg.drivers.contains(&c.key))
        .map(|c| c.label.as_str())
        .collect();
    if !waits.is_empty() && live.online == Some(false) {
        text.push(Line::from(Span::styled(
            format!(" No internet: {} will be downloaded at the first start.", waits.join(", ")),
            Style::default().fg(AMBER),
        )));
    }
    text.push(Line::from(""));
    let target = if cfg.disk.is_empty() { "THE TARGET DISK".to_string() } else { cfg.disk.clone() };
    text.push(Line::from(Span::styled(
        format!(" ! ALL DATA ON {target} WILL BE DESTROYED."),
        Style::default().fg(DANGER).add_modifier(Modifier::BOLD),
    )));
    text.push(Line::from(""));
    text.push(Line::from(" Press Enter to install, or n to go back."));
    f.render_widget(
        Paragraph::new(text).block(list_block(" Review & confirm ")).wrap(Wrap { trim: true }),
        area,
    );
}

/// Strip terminal escape sequences and carriage returns from a captured
/// subprocess output line. apt/curl progress output is full of `\r` and
/// ANSI CSI codes — rendering them raw into the TUI makes rows land at
/// wrong columns and the whole log staircase diagonally on the console.
fn sanitize_line(l: &str) -> String {
    let mut out = String::with_capacity(l.len());
    let mut in_esc = false;
    for c in l.chars() {
        match c {
            '\x1b' => in_esc = true,
            _ if in_esc => {
                if c.is_ascii_alphabetic() || c == '@' || c == '~' {
                    in_esc = false;
                }
            }
            '\r' | '\x0b' | '\x0c' => {}
            other => out.push(other),
        }
    }
    out
}

fn draw_progress(f: &mut ratatui::Frame, lines: &[String]) {
    let text: Vec<Line> = lines
        .iter()
        .map(|l| Line::from(Span::raw(sanitize_line(l))))
        .collect();
    let p = Paragraph::new(text).block(list_block(" Installing … ")).wrap(Wrap { trim: true });
    f.render_widget(p, f.area());
}

fn draw_done(f: &mut ratatui::Frame, lines: &[String]) {
    let failed = lines
        .last()
        .map(|l| l.starts_with("✗"))
        .unwrap_or(false);
    let header = if failed {
        Line::from(Span::styled(
            " ✗ Installation failed.",
            Style::default().fg(DANGER).add_modifier(Modifier::BOLD),
        ))
    } else {
        Line::from(Span::styled(
            " ✓ Installation complete.",
            Style::default().fg(Color::Green).add_modifier(Modifier::BOLD),
        ))
    };
    let mut text: Vec<Line> = vec![header, Line::from("")];
    text.extend(lines.iter().map(|l| Line::from(Span::raw(sanitize_line(l)))));
    text.push(Line::from(""));
    if failed {
        text.push(Line::from(" Details: /tmp/zyvon-install.log"));
    } else {
        text.push(Line::from(" Remove the install medium and reboot."));
    }
    text.push(Line::from(""));
    text.push(Line::from(" Press Enter to exit."));
    // Wrapped: an error message is longer than one line.
    f.render_widget(
        Paragraph::new(text).block(list_block(" Done ")).wrap(Wrap { trim: false }),
        f.area(),
    );
}

/// Handle a single key while editing text. Esc cancels (discards) the edit.
fn edit_text(buf: &mut String, key: crossterm::event::KeyEvent) -> Edit {
    match key.code {
        KeyCode::Enter => Edit::Commit,
        KeyCode::Esc => Edit::Cancel,
        KeyCode::Backspace => {
            buf.pop();
            Edit::Keep
        }
        KeyCode::Char(c) => {
            buf.push(c);
            Edit::Keep
        }
        _ => Edit::Keep,
    }
}

/// Non-interactive step printer (used by the `--disk` unattended path).
pub fn print_step(s: &str) {
    let Some(update) = s.strip_prefix('\r') else {
        eprintln!("\x1b[1;38;2;217;72;0m  ▶ {}\x1b[0m", s);
        return;
    };
    // How far the step is: a line when something new begins, not for
    // every percent.
    static LAST: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
    let what = update.split_once("%  ").map_or(update, |(_, w)| w);
    if let Ok(mut last) = LAST.lock()
        && *last != what
    {
        eprintln!("      {what}");
        *last = what.to_string();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn disk(name: &str, contents: &str, unusable: Option<&str>) -> Disk {
        Disk {
            name: name.to_string(),
            size_bytes: 64 << 30,
            model: String::new(),
            removable: false,
            tran: String::new(),
            contents: contents.to_string(),
            unusable: unusable.map(str::to_string),
        }
    }

    /// Type `text` and press Enter on `screen`; true when the field closed.
    fn enter(screen: Screen, text: &str, cfg: &mut Config, ed: &mut EditState) -> bool {
        let mut buf = text.to_string();
        commit_text(screen, &mut buf, cfg, ed)
    }

    #[test]
    fn a_new_password_is_typed_twice_and_replaces_the_old_one() {
        let mut cfg = Config::default();
        let mut ed = EditState::default();
        assert!(!enter(Screen::Password, "s3cret pass ", &mut cfg, &mut ed));
        assert_eq!(cfg.password, "zyvon", "set only after the second entry");
        assert!(enter(Screen::Password, "s3cret pass ", &mut cfg, &mut ed));
        // Exactly what was typed: not appended to the default, not trimmed.
        assert_eq!(cfg.password, "s3cret pass ");
    }

    #[test]
    fn mistyped_passwords_are_not_taken() {
        let mut cfg = Config::default();
        let mut ed = EditState::default();
        assert!(!enter(Screen::Password, "secret", &mut cfg, &mut ed));
        assert!(!enter(Screen::Password, "secert", &mut cfg, &mut ed));
        assert!(ed.mismatch);
        assert_eq!(cfg.password, "zyvon");
        // Start over: two matching entries.
        assert!(!enter(Screen::Password, "secret", &mut cfg, &mut ed));
        assert!(enter(Screen::Password, "secret", &mut cfg, &mut ed));
        assert_eq!(cfg.password, "secret");
        // Enter alone keeps it.
        let mut ed = EditState::default();
        assert!(enter(Screen::Password, "", &mut cfg, &mut ed));
        assert_eq!(cfg.password, "secret");
    }

    #[test]
    fn root_password() {
        let mut cfg = Config::default();
        let mut ed = EditState::default();
        assert!(!enter(Screen::RootPassword, "r00t", &mut cfg, &mut ed));
        assert!(enter(Screen::RootPassword, "r00t", &mut cfg, &mut ed));
        assert_eq!(cfg.root_password, "r00t");
        let mut ed = EditState::default();
        assert!(enter(Screen::RootPassword, "", &mut cfg, &mut ed));
        assert_eq!(cfg.root_password, "", "empty = root login disabled");
    }

    #[test]
    fn names_are_checked_on_enter() {
        let mut cfg = Config::default();
        let mut ed = EditState::default();
        assert!(!enter(Screen::Hostname, "my host", &mut cfg, &mut ed));
        assert!(ed.refused);
        assert_eq!(cfg.hostname, "zyvon");
        assert!(enter(Screen::Hostname, " web-01 ", &mut cfg, &mut ed));
        assert_eq!(cfg.hostname, "web-01");
        assert!(!enter(Screen::Username, "Admin", &mut cfg, &mut ed));
        assert!(!enter(Screen::Keymap, "us de", &mut cfg, &mut ed));
        assert!(enter(Screen::Keymap, "DE", &mut cfg, &mut ed));
        assert_eq!(cfg.keymap, "de");
        assert!(!enter(Screen::Timezone, "../../etc/passwd", &mut cfg, &mut ed));
        assert!(enter(Screen::Timezone, "", &mut cfg, &mut ed), "empty keeps the zone");
        assert_eq!(cfg.timezone, "UTC");
    }

    #[test]
    fn pickers_open_on_the_current_value() {
        let cfg = Config {
            keymap: "fi".to_string(),
            timezone: "Europe/Riga".to_string(),
            ..Config::default()
        };
        assert_eq!(KEYMAP_PRESETS[picker_start(Screen::Keymap, &cfg)], "fi");
        assert_eq!(TIMEZONE_PRESETS[picker_start(Screen::Timezone, &cfg)], "Europe/Riga");
        let custom = Config { keymap: "de-latin1".to_string(), ..cfg };
        assert_eq!(picker_start(Screen::Keymap, &custom), KEYMAP_PRESETS.len(), "custom…");
    }

    /// Draw one screen on an 80x24 console and return its text.
    fn render(screen: Screen, disks: &[Disk], cfg: &Config, disk_sel: usize) -> String {
        render_live(screen, disks, cfg, disk_sel, &Live::default())
    }

    fn render_live(screen: Screen, disks: &[Disk], cfg: &Config, disk_sel: usize, live: &Live) -> String {
        let mut term = Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        let menu = ListState::default();
        term.draw(|f| {
            draw_menu(f, screen, &menu, cfg, disks, &Input::None, &EditState::default(), disk_sel, 0, 0, live)
        })
        .unwrap();
        let buf = term.backend().buffer().clone();
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn disk_screen_on_an_80x24_console() {
        let mut stick = disk(
            "sda",
            r#"2 partitions: iso9660 "ZYVON_1_42_1", vfat"#,
            Some("in use: the zyvon install medium (live system)"),
        );
        stick.model = "SanDisk 3.2Gen1".to_string();
        stick.tran = "usb".to_string();
        let mut nvme = disk("nvme0n1", r#"4 partitions: vfat "SYSTEM", unformatted, ntfs "Windows", …"#, None);
        nvme.model = "Samsung SSD 980 PRO 500GB".to_string();
        nvme.tran = "nvme".to_string();
        let disks = [stick, nvme];
        let cfg = Config::default();
        let out = render(Screen::Disk, &disks, &cfg, 1);
        if std::env::var_os("SHOW_SCREENS").is_some() {
            println!("{out}");
        }
        assert!(out.contains("▶ nvme0n1"), "{out}");
        assert!(out.contains("SanDisk 3.2Gen1, USB  [in use]"), "{out}");
        assert!(out.contains("WARNING: everything on nvme0n1 is erased."), "{out}");
        let out = render(Screen::Disk, &disks, &cfg, 0);
        assert!(out.contains("Cannot install to sda: in use: the zyvon install medium"), "{out}");

        let cfg = Config { disk: "nvme0n1".to_string(), disk_info: disks[1].describe(), ..Config::default() };
        let out = render(Screen::Review, &disks, &cfg, 1);
        if std::env::var_os("SHOW_SCREENS").is_some() {
            println!("{out}");
        }
        assert!(out.contains("! ALL DATA ON nvme0n1 WILL BE DESTROYED."), "{out}");
        assert!(out.contains("Samsung SSD 980"), "{out}");
    }

    #[test]
    fn ssh_step_on_an_80x24_console() {
        assert!(MENU.iter().any(|m| matches!(m.target, Screen::Ssh)));
        // The number keys reach the first ten steps: those keep their places.
        assert!(matches!(MENU[6].target, Screen::Password));
        assert!(matches!(MENU[9].target, Screen::Timezone));

        let off = Config { ssh: false, ..Config::default() };
        let out = render(Screen::Ssh, &[], &off, 0);
        assert!(out.contains("[ ] SSH on"), "{out}");
        assert!(!out.contains("password of your own"), "{out}");
        assert!(!password_blocks_install(&off));

        let on = Config { ssh: true, ..Config::default() };
        let out = render(Screen::Ssh, &[], &on, 0);
        if std::env::var_os("SHOW_SCREENS").is_some() {
            println!("{out}\n{}", render(Screen::Menu, &[], &on, 0));
        }
        assert!(out.contains("[x] SSH on"), "{out}");
        assert!(out.contains("password of your own"), "{out}");
        assert!(password_blocks_install(&on), "zyvon/zyvon behind SSH");
        assert!(!password_blocks_install(&Config { password: "my-own-1".to_string(), ..on }));

        // Every step is visible at once.
        let out = render(Screen::Menu, &[], &off, 0);
        for m in MENU {
            assert!(out.contains(m.label), "{} is not on the screen:\n{out}", m.label);
        }
    }

    #[test]
    fn drivers_and_internet_on_an_80x24_console() {
        use crate::drivers::Choice;
        let choice = |key: &str, label: &str, detail: &str, source, default_on| Choice {
            key: key.to_string(),
            label: label.to_string(),
            detail: detail.to_string(),
            source,
            default_on,
        };
        let found = Found {
            choices: vec![
                choice("nvidia", "NVIDIA driver", "NVIDIA GeForce RTX 4070 Ti SUPER", Source::Download(Some(300)), true),
                choice("wifi", "Wi-Fi", "Intel Wi-Fi 6 AX200", Source::Medium, true),
                choice("bluetooth", "Bluetooth", "not found in this computer", Source::Medium, false),
            ],
            ready: vec!["AMD Radeon 780M (amdgpu)".to_string()],
        };
        let mut cfg = Config::default();
        let mut live = Live { has_wifi: true, ..Live::default() };
        assert!(render_live(Screen::Drivers, &[], &cfg, 0, &live).contains("Looking at this computer"));

        live.take(Job::Hardware(found), &mut cfg);
        assert_eq!(cfg.drivers, ["nvidia", "wifi"], "what the hardware needs");
        live.take(Job::Online(false), &mut cfg);
        let out = render_live(Screen::Drivers, &[], &cfg, 0, &live);
        if std::env::var_os("SHOW_SCREENS").is_some() {
            println!("{out}");
        }
        assert!(out.contains("▶ [x] NVIDIA driver"), "{out}");
        assert!(out.contains("download 300 MB"), "{out}");
        assert!(out.contains("  [x] Wi-Fi"), "{out}");
        assert!(out.contains("  [ ] Bluetooth"), "{out}");
        assert!(out.contains("AMD Radeon 780M (amdgpu)"), "{out}");
        assert!(out.contains("press w for Wi-Fi"), "{out}");
        assert!(out.contains("NVIDIA driver: NVIDIA's own driver: full speed"), "{out}");
        assert!(out.contains("first start with internet"), "{out}");
        let out = render_live(Screen::Review, &[], &cfg, 0, &live);
        assert!(out.contains("No internet: NVIDIA driver will be downloaded"), "{out}");
        live.take(Job::Online(true), &mut cfg);
        let out = render_live(Screen::Drivers, &[], &cfg, 0, &live);
        assert!(out.contains("Internet: connected") && !out.contains("first start"), "{out}");

        // A choice of the user's own is not replaced by what is found.
        let mut own = Config { drivers: vec!["wifi".to_string()], drivers_auto: false, ..Config::default() };
        Live::default().take(Job::Hardware(live.found.clone().unwrap()), &mut own);
        assert_eq!(own.drivers, ["wifi"]);

        live.networks = (0..20)
            .map(|i| Network { signal: 90 - i * 4, security: "wpa".to_string(), name: format!("Net {i}") })
            .collect();
        live.net_sel = 19;
        live.said = Some(("wrong password for Net 19".to_string(), true));
        let out = render_live(Screen::Internet, &[], &cfg, 0, &live);
        if std::env::var_os("SHOW_SCREENS").is_some() {
            println!("{out}");
        }
        assert!(out.contains("Net 19") && !out.contains("Net 2 "), "{out}");
        assert!(out.contains("wrong password for Net 19"), "{out}");
    }

    #[test]
    fn long_names_are_cut_to_their_column() {
        assert_eq!(fit("abc", 5), "abc  ");
        assert_eq!(fit("abcdef", 5), "abcd…");
        assert_eq!(fit("õäöüš", 5), "õäöüš");
    }

    #[test]
    fn install_now_shows_the_disk_unless_it_is_the_only_blank_one() {
        let stick = disk("sda", "2 partitions: iso9660, vfat", Some("in use: live medium"));
        let blank = disk("vda", "no partitions", None);
        let windows = disk("nvme0n1", "4 partitions: vfat, ntfs, …", None);
        // A VM with one empty disk (and the stick): straight to the install.
        assert!(!needs_review(&[stick.clone(), blank.clone()], "vda"));
        // Data on the disk: review first.
        assert!(needs_review(&[stick.clone(), windows.clone()], "nvme0n1"));
        // Two disks to choose from: review first, even for the blank one.
        assert!(needs_review(&[blank, windows, stick], "vda"));
    }
}
