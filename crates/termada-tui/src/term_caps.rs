//! Host terminal capability detection and colour quantization so Termada
//! draws cleanly on every terminal — from Ghostty and Kitty to macOS
//! Terminal.app, Windows Terminal, tmux, SSH, mosh, and the Linux console.

use ratatui::style::Color;

/// Colour depth the host terminal renders accurately.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorDepth {
    /// 24-bit RGB (`CSI 38;2;r;g;b m`).
    #[default]
    Truecolor,
    /// xterm 256-colour palette (`CSI 38;5;n m`).
    Indexed256,
    /// Standard 16 ANSI colours.
    Ansi16,
}

/// Capabilities detected from the host terminal environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TermCaps {
    /// Colour depth supported by the host terminal.
    pub color_depth: ColorDepth,
    /// Safe to probe and use the Kitty graphics protocol (APC).
    pub kitty_graphics: bool,
    /// Safe to query OSC 10/11 foreground and background colours.
    pub osc_colors: bool,
    /// Safe to poll OSC 10/11 periodically (false over SSH/mosh/tmux to
    /// avoid delayed escape replies leaking into prompts).
    pub poll_osc_colors: bool,
    /// Supports DEC synchronized output (`CSI ? 2026 h/l`).
    pub sync_output: bool,
    /// Safe to probe Kitty keyboard enhancement flags on startup.
    pub keyboard_enhancement: bool,
    /// Prefer unambiguous single-width glyphs over symbols that render wide
    /// or misalign borders on Terminal.app, ConHost, or the Linux console.
    pub safe_glyphs: bool,
    /// Host terminal reliably renders Nerd Font Private Use Area glyphs
    /// (built-in Nerd Font symbols in Ghostty/WezTerm, or explicit opt-in).
    pub nerd_icons: bool,
    /// Running inside tmux (needs DCS passthrough for OSC 52 / notifications).
    pub in_tmux: bool,
    /// Running inside a mosh session (`mosh-server` ancestor or mosh env).
    pub in_mosh: bool,
    /// Host terminal forwards macOS `cmd+` shortcuts to Termada.
    pub mac_cmd_keys: bool,
}

impl Default for TermCaps {
    fn default() -> Self {
        Self {
            color_depth: ColorDepth::Truecolor,
            kitty_graphics: true,
            osc_colors: true,
            poll_osc_colors: true,
            sync_output: true,
            keyboard_enhancement: true,
            safe_glyphs: false,
            nerd_icons: true,
            in_tmux: false,
            in_mosh: false,
            mac_cmd_keys: false,
        }
    }
}

impl TermCaps {
    /// Detects capabilities from the current process environment.
    pub fn from_env() -> Self {
        Self::detect_with_mosh(
            |name| std::env::var(name).ok(),
            cfg!(target_os = "macos"),
            ancestor_is_mosh_server(),
        )
    }

    /// Detects capabilities from `var` and whether the client runs on macOS.
    pub fn detect(var: impl Fn(&str) -> Option<String>, is_macos: bool) -> Self {
        Self::detect_with_mosh(var, is_macos, false)
    }

    fn detect_with_mosh(
        var: impl Fn(&str) -> Option<String>,
        is_macos: bool,
        mosh_ancestor: bool,
    ) -> Self {
        let term = var("TERM").unwrap_or_default().to_ascii_lowercase();
        let colorterm = var("COLORTERM").unwrap_or_default().to_ascii_lowercase();
        let term_program = var("TERM_PROGRAM").unwrap_or_default();
        let term_program_lower = term_program.to_ascii_lowercase();
        let lc_terminal = var("LC_TERMINAL").unwrap_or_default();

        let in_tmux = var("TMUX").is_some_and(|v| !v.is_empty());
        let in_screen = var("STY").is_some_and(|v| !v.is_empty());
        let in_mosh = mosh_ancestor
            || var("MOSH").is_some_and(|v| !v.is_empty())
            || term_program_lower.contains("moshi");
        let in_ssh = var("SSH_CONNECTION").is_some_and(|v| !v.is_empty())
            || var("SSH_TTY").is_some_and(|v| !v.is_empty());
        let no_color = var("NO_COLOR").is_some_and(|v| !v.is_empty());

        let is_apple_terminal = term_program == "Apple_Terminal";
        let is_bundled_nerd_program = term_program_lower.contains("moshi")
            || term_program_lower.contains("blink")
            || term_program_lower.contains("termius")
            || term_program_lower.contains("tabby");
        let is_dumb_or_console = matches!(
            term.as_str(),
            "dumb" | "linux" | "vt100" | "vt220" | "ansi" | "cons25"
        );
        let is_kitty =
            var("KITTY_WINDOW_ID").is_some() || term == "xterm-kitty" || term_program == "kitty";
        let is_ghostty = var("GHOSTTY_RESOURCES_DIR").is_some()
            || term == "xterm-ghostty"
            || term_program == "ghostty";
        let is_wezterm =
            var("WEZTERM_EXECUTABLE").is_some() || term == "wezterm" || term_program == "WezTerm";
        let is_iterm = term_program == "iTerm.app" || lc_terminal == "iTerm2";
        let is_konsole = var("KONSOLE_VERSION").is_some();
        let is_windows_terminal = var("WT_SESSION").is_some();
        let is_foot = term == "foot" || term == "foot-extra";
        let is_alacritty = term == "alacritty" || term_program == "Alacritty";
        let is_rio = term == "rio" || term_program == "rio";
        let is_warp = term_program == "WarpTerminal";
        let is_vscode = term_program == "vscode";

        let known_truecolor_program = is_ghostty
            || is_kitty
            || is_wezterm
            || is_iterm
            || is_konsole
            || is_windows_terminal
            || is_foot
            || is_alacritty
            || is_rio
            || is_warp
            || is_vscode
            || matches!(term_program.as_str(), "Hyper" | "Tabby" | "contour");

        let color_depth = if no_color || is_dumb_or_console {
            ColorDepth::Ansi16
        } else if is_apple_terminal {
            // macOS Terminal.app supports 256-colour SGR but not 24-bit RGB.
            ColorDepth::Indexed256
        } else if colorterm.contains("truecolor")
            || colorterm.contains("24bit")
            || known_truecolor_program
            || term.contains("direct")
            || term.contains("truecolor")
            || term.contains("24bit")
        {
            ColorDepth::Truecolor
        } else if term.contains("256color") {
            ColorDepth::Indexed256
        } else if term.is_empty() || term == "xterm" || term == "screen" || term == "tmux" {
            ColorDepth::Ansi16
        } else {
            ColorDepth::Indexed256
        };

        // Only emit the Kitty graphics APC probe on terminals that understand
        // it cleanly; other terminals or multiplexers can display APC garbage.
        let kitty_graphics = !in_tmux
            && !in_screen
            && !is_apple_terminal
            && !is_dumb_or_console
            && (is_ghostty || is_kitty || is_wezterm || is_konsole || is_rio || is_warp);

        let osc_colors = !is_dumb_or_console && !in_screen;
        // Polling OSC 10/11 every 5 s over high-latency SSH/mosh or tmux risks
        // split replies leaking into prompts. Query on start/focus instead.
        let poll_osc_colors = osc_colors && !in_ssh && !in_mosh && !in_tmux;

        let sync_output = !is_apple_terminal && !is_dumb_or_console && !in_screen;

        let keyboard_enhancement = !is_apple_terminal && !is_dumb_or_console && !in_screen;

        let safe_glyphs = is_apple_terminal
            || is_dumb_or_console
            || var("TERMADA_ASCII").is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));

        // Terminals that bundle Nerd Font symbols natively (plus mosh clients)
        // keep Nerd icons by default; other terminals use universal Unicode
        // until the user opts in via settings or `TERMADA_NERD_ICONS=1`.
        let nerd_icons = !is_apple_terminal
            && !is_dumb_or_console
            && (is_ghostty
                || is_wezterm
                || is_warp
                || is_bundled_nerd_program
                || in_mosh
                || var("TERMADA_NERD_ICONS")
                    .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true")));

        // Terminal.app intercepts Cmd+key at the window layer; show prefix
        // shortcuts there instead of dead Cmd hints.
        let mac_cmd_keys = is_macos
            && !is_apple_terminal
            && !in_ssh
            && !in_mosh
            && (is_ghostty
                || is_kitty
                || is_wezterm
                || is_iterm
                || is_alacritty
                || is_rio
                || is_warp
                || term_program.is_empty());

        Self {
            color_depth,
            kitty_graphics,
            osc_colors,
            poll_osc_colors,
            sync_output,
            keyboard_enhancement,
            safe_glyphs,
            nerd_icons,
            in_tmux,
            in_mosh,
            mac_cmd_keys,
        }
    }

    /// Refines environment-detected capabilities using empirical replies from
    /// the host terminal's startup probe.
    pub fn apply_probe(&mut self, reply: &ProbeReply) {
        if let Some(sync) = reply.sync_output {
            self.sync_output = sync;
        }
        if let Some(width) = reply.border_glyph_width {
            self.safe_glyphs = width != 1;
        }
        if let Some(ver) = reply.xtversion.as_deref() {
            let lower = ver.to_ascii_lowercase();
            if lower.contains("ghostty") || lower.contains("wezterm") {
                self.color_depth = ColorDepth::Truecolor;
                self.nerd_icons = true;
                self.kitty_graphics = !self.in_tmux;
                self.osc_colors = true;
                self.keyboard_enhancement = true;
            } else if lower.contains("moshi")
                || lower.contains("blink")
                || lower.contains("warp")
                || lower.contains("termius")
                || lower.contains("tabby")
            {
                self.color_depth = ColorDepth::Truecolor;
                self.nerd_icons = true;
                self.osc_colors = true;
            } else if lower.contains("kitty") {
                self.color_depth = ColorDepth::Truecolor;
                self.kitty_graphics = !self.in_tmux;
                self.osc_colors = true;
                self.keyboard_enhancement = true;
            } else if lower.contains("iterm")
                || lower.contains("foot")
                || lower.contains("alacritty")
                || lower.contains("rex")
                || lower.contains("contour")
                || lower.contains("rio")
            {
                self.color_depth = ColorDepth::Truecolor;
                self.osc_colors = true;
            }
        }
    }
}

/// Answers parsed from the one-RTT raw startup capability probe.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProbeReply {
    /// Foreground and background RGB reported via `OSC 10` / `OSC 11`.
    pub host_colors: crate::theme::HostColors,
    /// DEC mode 2026 (Synchronized Output) support from `DECRQM`.
    pub sync_output: Option<bool>,
    /// Terminal identity string from `XTVERSION` (`DCS >| ... ST`).
    pub xtversion: Option<String>,
    /// Empirically measured column advance of an ambiguous border glyph (`⤢`)
    /// from `CSI 6 n` (Cursor Position Report).
    pub border_glyph_width: Option<u16>,
    /// True once primary device attributes (`DA1`) arrived, marking the end
    /// of the terminal's FIFO reply burst.
    pub da1_seen: bool,
}

/// Builds the single-RTT startup probe sequence sent on the fresh alternate
/// screen before the input reader starts.
pub fn startup_probe_bytes(caps: TermCaps) -> Vec<u8> {
    let mut out = Vec::with_capacity(96);
    if caps.osc_colors {
        // BEL-terminated OSC 10/11 works across modern and legacy terminals.
        out.extend_from_slice(b"\x1b]10;?\x07\x1b]11;?\x07");
    }
    // DECRQM for DEC mode 2026 (Synchronized Output) + XTVERSION.
    out.extend_from_slice(b"\x1b[?2026$p\x1b[>0q");
    // Measure real cell advance of `⤢` at (1, 1), then clear row 1 cleanly.
    out.extend_from_slice("\x1b[1;1H⤢\x1b[6n\x1b[1;1H\x1b[2K".as_bytes());
    // Primary DA1 sentinel: every terminal answers this last in FIFO order.
    out.extend_from_slice(b"\x1b[c");
    out
}

impl ProbeReply {
    /// Parses concatenated escape-sequence replies from raw stdin bytes.
    pub fn parse(raw: &[u8]) -> Self {
        let mut out = Self::default();
        let mut i = 0;
        while i < raw.len() {
            if raw[i] != 0x1b || i + 1 >= raw.len() {
                i += 1;
                continue;
            }
            match raw[i + 1] {
                // OSC: ESC ] ... (BEL | ESC \)
                b']' => {
                    let start = i + 2;
                    let Some((end, next)) = find_osc_or_dcs_end(raw, start, true) else {
                        break;
                    };
                    if let Ok(body) = std::str::from_utf8(&raw[start..end])
                        && let Some(colors) = out.host_colors.with_reply(body)
                    {
                        out.host_colors = colors;
                    }
                    i = next;
                }
                // DCS: ESC P >| <version> ESC \
                b'P' => {
                    let start = i + 2;
                    let Some((end, next)) = find_osc_or_dcs_end(raw, start, false) else {
                        break;
                    };
                    if let Ok(body) = std::str::from_utf8(&raw[start..end])
                        && let Some(ver) = body.strip_prefix(">|")
                    {
                        let trimmed = ver.trim();
                        if !trimmed.is_empty() {
                            out.xtversion = Some(trimmed.to_owned());
                        }
                    }
                    i = next;
                }
                // CSI: ESC [ ... <final 0x40..=0x7e>
                b'[' => {
                    let start = i + 2;
                    let Some(end) = raw[start..]
                        .iter()
                        .position(|&b| (0x40..=0x7e).contains(&b))
                    else {
                        break;
                    };
                    let final_byte = raw[start + end];
                    let params = std::str::from_utf8(&raw[start..start + end]).unwrap_or_default();
                    match final_byte {
                        // DECRPM: CSI ? 2026 ; <status> $ y
                        b'y' => {
                            if let Some(rest) = params.strip_prefix("?2026;")
                                && let Some(code) = rest.strip_suffix('$')
                            {
                                out.sync_output = match code {
                                    "1" | "2" => Some(true),
                                    "0" | "3" | "4" => Some(false),
                                    _ => out.sync_output,
                                };
                            }
                        }
                        // CPR: CSI <row> ; <col> R
                        b'R' => {
                            if let Some((row_s, col_s)) = params.split_once(';')
                                && row_s.parse::<u16>().ok() == Some(1)
                                && let Ok(col) = col_s.parse::<u16>()
                            {
                                out.border_glyph_width = Some(col.saturating_sub(1));
                            }
                        }
                        // Primary DA1: CSI ? ... c
                        b'c' if params.starts_with('?') => {
                            out.da1_seen = true;
                        }
                        _ => {}
                    }
                    i = start + end + 1;
                }
                _ => {
                    i += 1;
                }
            }
        }
        out
    }
}

/// Finds the end of an OSC or DCS body starting at `start`, returning
/// `(body_end, next_index)`.
fn find_osc_or_dcs_end(raw: &[u8], start: usize, allow_bel: bool) -> Option<(usize, usize)> {
    let mut j = start;
    while j < raw.len() {
        if allow_bel && raw[j] == 0x07 {
            return Some((j, j + 1));
        }
        if raw[j] == 0x1b && j + 1 < raw.len() && raw[j + 1] == b'\\' {
            return Some((j, j + 2));
        }
        j += 1;
    }
    None
}

/// Maps `color` to the nearest colour the host terminal can display at `depth`.
pub fn quantize(color: Color, depth: ColorDepth) -> Color {
    match depth {
        ColorDepth::Truecolor => color,
        ColorDepth::Indexed256 => match color {
            Color::Rgb(r, g, b) => Color::Indexed(rgb_to_256(r, g, b)),
            other => other,
        },
        ColorDepth::Ansi16 => match color {
            Color::Rgb(r, g, b) => rgb_to_ansi16(r, g, b),
            Color::Indexed(i) if i >= 16 => {
                let (r, g, b) = index_256_to_rgb(i);
                rgb_to_ansi16(r, g, b)
            }
            other => other,
        },
    }
}

/// Wraps an OSC escape sequence in tmux DCS passthrough when `in_tmux` is true.
pub fn wrap_tmux_passthrough(seq: &str, in_tmux: bool) -> String {
    if in_tmux {
        format!("\x1bPtmux;{}\x1b\\", seq.replace('\x1b', "\x1b\x1b"))
    } else {
        seq.to_owned()
    }
}

/// Formats an OSC 52 clipboard sequence, wrapped for tmux when `in_tmux` is true.
pub fn osc52_sequence(encoded_base64: &str, in_tmux: bool) -> String {
    let seq = format!("\x1b]52;c;{encoded_base64}\x07");
    wrap_tmux_passthrough(&seq, in_tmux)
}

/// Weighted perceptual RGB distance squared.
fn dist_sq(a: (u8, u8, u8), b: (u8, u8, u8)) -> u32 {
    let dr = u32::from(a.0.abs_diff(b.0));
    let dg = u32::from(a.1.abs_diff(b.1));
    let db = u32::from(a.2.abs_diff(b.2));
    2 * dr * dr + 4 * dg * dg + 3 * db * db
}

/// Nearest xterm 256-colour index (from the 6×6×6 cube 16..=231 and 24-step
/// grayscale ramp 232..=255).
fn rgb_to_256(r: u8, g: u8, b: u8) -> u8 {
    const CUBE: [u8; 6] = [0, 95, 135, 175, 215, 255];
    let nearest_cube = |v: u8| -> usize {
        let mut best = 0;
        let mut best_d = u8::MAX;
        for (i, &c) in CUBE.iter().enumerate() {
            let d = v.abs_diff(c);
            if d < best_d {
                best_d = d;
                best = i;
            }
        }
        best
    };

    let ci = nearest_cube(r);
    let cj = nearest_cube(g);
    let ck = nearest_cube(b);
    let cube_idx = u8::try_from(16 + 36 * ci + 6 * cj + ck).unwrap_or(231);
    let cube_dist = dist_sq((r, g, b), (CUBE[ci], CUBE[cj], CUBE[ck]));

    // Nearest 24-step grayscale entry: 8 + 10 * k for k in 0..24.
    let avg = u8::try_from((u32::from(r) * 299 + u32::from(g) * 587 + u32::from(b) * 114) / 1000)
        .unwrap_or(u8::MAX);
    let gray_k = avg.saturating_sub(8).saturating_add(5) / 10;
    let gray_k = gray_k.min(23);
    let gray_v = 8 + gray_k * 10;
    let gray_idx = 232 + gray_k;
    let gray_dist = dist_sq((r, g, b), (gray_v, gray_v, gray_v));

    if gray_dist < cube_dist {
        gray_idx
    } else {
        cube_idx
    }
}

/// Approximate RGB value of an xterm 256-colour index.
fn index_256_to_rgb(index: u8) -> (u8, u8, u8) {
    const CUBE: [u8; 6] = [0, 95, 135, 175, 215, 255];
    if index >= 232 {
        let v = 8 + (index - 232) * 10;
        return (v, v, v);
    }
    if index >= 16 {
        let n = index - 16;
        return (
            CUBE[usize::from(n / 36)],
            CUBE[usize::from((n % 36) / 6)],
            CUBE[usize::from(n % 6)],
        );
    }
    ANSI16_RGB[usize::from(index)].1
}

const ANSI16_RGB: [(Color, (u8, u8, u8)); 16] = [
    (Color::Black, (0, 0, 0)),
    (Color::Red, (205, 49, 49)),
    (Color::Green, (13, 188, 121)),
    (Color::Yellow, (229, 229, 16)),
    (Color::Blue, (36, 114, 200)),
    (Color::Magenta, (188, 63, 188)),
    (Color::Cyan, (17, 168, 205)),
    (Color::Gray, (204, 204, 204)),
    (Color::DarkGray, (102, 102, 102)),
    (Color::LightRed, (241, 76, 76)),
    (Color::LightGreen, (35, 209, 139)),
    (Color::LightYellow, (245, 245, 67)),
    (Color::LightBlue, (59, 142, 234)),
    (Color::LightMagenta, (214, 112, 214)),
    (Color::LightCyan, (41, 184, 219)),
    (Color::White, (242, 242, 242)),
];

fn rgb_to_ansi16(r: u8, g: u8, b: u8) -> Color {
    let mut best_color = Color::Gray;
    let mut best_dist = u32::MAX;
    for (color, rgb) in ANSI16_RGB {
        let d = dist_sq((r, g, b), rgb);
        if d < best_dist {
            best_dist = d;
            best_color = color;
        }
    }
    best_color
}

/// Walks parent processes on Linux to see whether this client runs inside a
/// `mosh-server` session (mosh strips `TERM_PROGRAM` and `SSH_CONNECTION`).
#[cfg(target_os = "linux")]
fn ancestor_is_mosh_server() -> bool {
    let mut pid = std::process::id();
    for _ in 0..8 {
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            break;
        };
        let Some(open) = stat.find('(') else { break };
        let Some(close) = stat.rfind(')') else { break };
        let comm = &stat[open + 1..close];
        if comm == "mosh-server" {
            return true;
        }
        let Some(ppid) = stat[close + 1..]
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u32>().ok())
        else {
            break;
        };
        if ppid <= 1 || ppid == pid {
            break;
        }
        pid = ppid;
    }
    false
}

#[cfg(target_os = "macos")]
fn ancestor_is_mosh_server() -> bool {
    let mut pid = std::process::id();
    for _ in 0..8 {
        let Ok(out) = std::process::Command::new("ps")
            .args(["-o", "ppid=,comm=", "-p", &pid.to_string()])
            .output()
        else {
            break;
        };
        if !out.status.success() {
            break;
        }
        let line = String::from_utf8_lossy(&out.stdout);
        let mut parts = line.split_whitespace();
        let Some(ppid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else {
            break;
        };
        let comm = parts.next().unwrap_or("");
        let name = std::path::Path::new(comm)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(comm);
        if name == "mosh-server" {
            return true;
        }
        if ppid <= 1 || ppid == pid {
            break;
        }
        pid = ppid;
    }
    false
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn ancestor_is_mosh_server() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |key| {
            pairs
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| (*v).to_owned())
        }
    }

    #[test]
    fn apple_terminal_uses_256_colours_safe_glyphs_and_no_apc() {
        let caps = TermCaps::detect(
            env(&[
                ("TERM", "xterm-256color"),
                ("TERM_PROGRAM", "Apple_Terminal"),
            ]),
            true,
        );
        assert_eq!(caps.color_depth, ColorDepth::Indexed256);
        assert!(!caps.kitty_graphics);
        assert!(!caps.sync_output);
        assert!(!caps.keyboard_enhancement);
        assert!(caps.safe_glyphs);
        assert!(!caps.mac_cmd_keys);
    }

    #[test]
    fn ghostty_on_macos_gets_full_capabilities() {
        let caps = TermCaps::detect(
            env(&[
                ("TERM", "xterm-ghostty"),
                ("TERM_PROGRAM", "ghostty"),
                ("COLORTERM", "truecolor"),
            ]),
            true,
        );
        assert_eq!(caps.color_depth, ColorDepth::Truecolor);
        assert!(caps.kitty_graphics);
        assert!(caps.osc_colors);
        assert!(caps.poll_osc_colors);
        assert!(caps.sync_output);
        assert!(caps.keyboard_enhancement);
        assert!(!caps.safe_glyphs);
        assert!(caps.mac_cmd_keys);
    }

    #[test]
    fn ssh_and_tmux_disable_osc_polling_and_kitty_apc() {
        let ssh = TermCaps::detect(
            env(&[
                ("TERM", "xterm-256color"),
                ("SSH_CONNECTION", "1.2.3.4 1234 5.6.7.8 22"),
            ]),
            false,
        );
        assert_eq!(ssh.color_depth, ColorDepth::Indexed256);
        assert!(!ssh.poll_osc_colors);
        assert!(!ssh.kitty_graphics);

        let tmux = TermCaps::detect(
            env(&[
                ("TERM", "tmux-256color"),
                ("COLORTERM", "truecolor"),
                ("TMUX", "/tmp/tmux-1000/default,123,0"),
            ]),
            false,
        );
        assert_eq!(tmux.color_depth, ColorDepth::Truecolor);
        assert!(tmux.in_tmux);
        assert!(!tmux.kitty_graphics);
        assert!(!tmux.poll_osc_colors);
    }

    #[test]
    fn linux_console_uses_ansi16_and_safe_glyphs() {
        let caps = TermCaps::detect(env(&[("TERM", "linux")]), false);
        assert_eq!(caps.color_depth, ColorDepth::Ansi16);
        assert!(!caps.osc_colors);
        assert!(!caps.sync_output);
        assert!(caps.safe_glyphs);
    }

    #[test]
    fn rgb_quantizes_to_256_and_ansi16() {
        assert_eq!(
            quantize(Color::Rgb(137, 180, 250), ColorDepth::Truecolor),
            Color::Rgb(137, 180, 250)
        );
        assert!(matches!(
            quantize(Color::Rgb(137, 180, 250), ColorDepth::Indexed256),
            Color::Indexed(_)
        ));
        assert_eq!(
            quantize(Color::Rgb(24, 24, 24), ColorDepth::Indexed256),
            Color::Indexed(234)
        );
        assert_eq!(
            quantize(Color::Rgb(240, 60, 60), ColorDepth::Ansi16),
            Color::LightRed
        );
        assert_eq!(quantize(Color::Reset, ColorDepth::Ansi16), Color::Reset);
    }

    #[test]
    fn osc52_wraps_in_tmux_dcs_passthrough() {
        assert_eq!(osc52_sequence("aGk=", false), "\x1b]52;c;aGk=\x07");
        assert_eq!(
            osc52_sequence("aGk=", true),
            "\x1bPtmux;\x1b\x1b]52;c;aGk=\x07\x1b\\"
        );
    }

    #[test]
    fn startup_probe_recognizes_ghostty_over_ssh_and_host_colors() {
        let mut caps = TermCaps::detect(
            env(&[
                ("TERM", "xterm-256color"),
                ("SSH_CONNECTION", "1.2.3.4 1234 5.6.7.8 22"),
            ]),
            false,
        );
        assert_eq!(caps.color_depth, ColorDepth::Indexed256);
        assert!(!caps.nerd_icons);

        let raw = concat!(
            "\x1b]10;rgb:c0c0/caca/f5f5\x07",
            "\x1b]11;rgb:1a1a/1b1b/2626\x1b\\",
            "\x1b[?2026;2$y",
            "\x1bP>|ghostty 1.1.3\x1b\\",
            "\x1b[1;2R",
            "\x1b[?62;22c",
        );
        let reply = ProbeReply::parse(raw.as_bytes());
        assert!(reply.da1_seen);
        assert_eq!(reply.host_colors.text, Some((0xc0, 0xca, 0xf5)));
        assert_eq!(reply.host_colors.background, Some((0x1a, 0x1b, 0x26)));
        assert_eq!(reply.sync_output, Some(true));
        assert_eq!(reply.xtversion.as_deref(), Some("ghostty 1.1.3"));
        assert_eq!(reply.border_glyph_width, Some(1));

        caps.apply_probe(&reply);
        assert_eq!(caps.color_depth, ColorDepth::Truecolor);
        assert!(caps.nerd_icons);
        assert!(caps.sync_output);
        assert!(!caps.safe_glyphs);
    }

    #[test]
    fn startup_probe_enables_safe_glyphs_when_symbol_measures_two_cells_wide() {
        let mut caps = TermCaps::default();
        let raw = b"\x1b[?2026;0$y\x1b[1;3R\x1b[?1;2c";
        let reply = ProbeReply::parse(raw);
        assert!(reply.da1_seen);
        assert_eq!(reply.sync_output, Some(false));
        assert_eq!(reply.border_glyph_width, Some(2));

        caps.apply_probe(&reply);
        assert!(!caps.sync_output);
        assert!(caps.safe_glyphs);
    }

    #[test]
    fn matching_for_uses_stepped_256_surfaces_when_osc_colors_missing() {
        let dark = crate::theme::matching_for(
            crate::theme::HostColors::default(),
            false,
            ColorDepth::Indexed256,
        );
        assert_ne!(dark.panel_bg, dark.active_row_bg);
        assert_ne!(dark.active_row_bg, dark.selection_bg);
        let light = crate::theme::matching_for(
            crate::theme::HostColors::default(),
            true,
            ColorDepth::Indexed256,
        );
        assert_ne!(light.panel_bg, light.selection_bg);
        assert_ne!(dark.panel_bg, light.panel_bg);
        // 256-colour fallback uses readable 256-colour accents rather than
        // dark ANSI blue so `on_accent()` stays legible on both dark and light.
        assert_eq!(dark.accent, Color::Indexed(111));
        assert_eq!(light.accent, Color::Indexed(26));
        assert_ne!(dark.accent, dark.on_accent());
        assert_ne!(light.accent, light.on_accent());

        // 256-colour terminals that DO answer OSC 10/11 (like macOS Terminal.app)
        // must also keep the readable 256-colour accent rather than dark ANSI blue.
        let terminal_app_dark = crate::theme::matching_for(
            crate::theme::HostColors {
                text: Some((242, 242, 242)),
                background: Some((30, 30, 30)),
            },
            false,
            ColorDepth::Indexed256,
        );
        assert_eq!(terminal_app_dark.accent, Color::Indexed(111));
        let terminal_app_light = crate::theme::matching_for(
            crate::theme::HostColors {
                text: Some((20, 20, 20)),
                background: Some((255, 255, 255)),
            },
            false,
            ColorDepth::Indexed256,
        );
        assert_eq!(terminal_app_light.accent, Color::Indexed(26));
    }

    #[test]
    fn mosh_and_moshi_keep_nerd_icons_and_disable_osc_polling() {
        let mut caps = TermCaps::detect(env(&[("TERM", "xterm-256color")]), false);
        caps.apply_probe(&ProbeReply {
            xtversion: Some("Moshi 1.4".into()),
            ..ProbeReply::default()
        });
        assert!(caps.nerd_icons, "Moshi XTVERSION should keep Nerd icons");

        let mosh_caps = TermCaps::detect(
            env(&[("TERM", "xterm-256color"), ("TERM_PROGRAM", "Moshi")]),
            false,
        );
        assert!(
            mosh_caps.nerd_icons,
            "TERM_PROGRAM=Moshi should keep Nerd icons"
        );
        assert!(!mosh_caps.poll_osc_colors);

        let mosh_server =
            TermCaps::detect_with_mosh(env(&[("TERM", "xterm-256color")]), false, true);
        assert!(mosh_server.in_mosh);
        assert!(mosh_server.nerd_icons);
        assert!(!mosh_server.poll_osc_colors);

        let warp = TermCaps::detect(env(&[("TERM_PROGRAM", "WarpTerminal")]), true);
        assert!(warp.nerd_icons);
        let termius = TermCaps::detect(env(&[("TERM_PROGRAM", "Termius")]), true);
        assert!(termius.nerd_icons);
    }
}
