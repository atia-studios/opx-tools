use std::io::{self, IsTerminal};

const BRAND: (u8, u8, u8) = (0x22, 0xD3, 0xEE);
const PRIMARY: (u8, u8, u8) = (0xF1, 0xF5, 0xF9);
const SECONDARY: (u8, u8, u8) = (0x94, 0xA3, 0xB8);
const SUCCESS: (u8, u8, u8) = (0x22, 0xC5, 0x5E);
const WARNING: (u8, u8, u8) = (0xF5, 0x9E, 0x0B);
const ERROR: (u8, u8, u8) = (0xEF, 0x44, 0x44);
const PROGRESS: (u8, u8, u8) = (0x38, 0xBD, 0xF8);
const SEPARATOR: (u8, u8, u8) = (0x47, 0x55, 0x69);

fn enabled(terminal: bool) -> bool {
    terminal
        && std::env::var_os("NO_COLOR").is_none()
        && !std::env::var("TERM").is_ok_and(|term| term == "dumb")
}

fn true_color() -> bool {
    std::env::var("COLORTERM").is_ok_and(|v| matches!(v.as_str(), "truecolor" | "24bit"))
        || std::env::var("TERM").is_ok_and(|v| v.contains("24bit") || v.contains("direct"))
}

fn ansi_color(text: &str, rgb: (u8, u8, u8), bold: bool, terminal: bool) -> String {
    if !enabled(terminal) {
        return text.to_owned();
    }
    let (r, g, b) = rgb;
    let style = if bold { "1;" } else { "" };
    if true_color() {
        format!("\x1b[{style}38;2;{r};{g};{b}m{text}\x1b[0m")
    } else if std::env::var("TERM").is_ok_and(|v| v.contains("256color")) {
        let to_cube = |v: u8| ((v as u16 * 5 + 127) / 255) as u8;
        let code = 16 + 36 * to_cube(r) + 6 * to_cube(g) + to_cube(b);
        format!("\x1b[{style}38;5;{code}m{text}\x1b[0m")
    } else {
        const ANSI: [(u8, u8, u8); 16] = [
            (0, 0, 0),
            (205, 0, 0),
            (0, 205, 0),
            (205, 205, 0),
            (0, 0, 238),
            (205, 0, 205),
            (0, 205, 205),
            (229, 229, 229),
            (127, 127, 127),
            (255, 0, 0),
            (0, 255, 0),
            (255, 255, 0),
            (92, 92, 255),
            (255, 0, 255),
            (0, 255, 255),
            (255, 255, 255),
        ];
        let index = ANSI
            .iter()
            .enumerate()
            .min_by_key(|(_, (cr, cg, cb))| {
                let dr = i32::from(r) - i32::from(*cr);
                let dg = i32::from(g) - i32::from(*cg);
                let db = i32::from(b) - i32::from(*cb);
                dr * dr + dg * dg + db * db
            })
            .map_or(7, |(index, _)| index);
        let code = if index < 8 {
            30 + index
        } else {
            90 + index - 8
        };
        format!("\x1b[{style}{code}m{text}\x1b[0m")
    }
}

fn color(text: &str, rgb: (u8, u8, u8), bold: bool) -> String {
    ansi_color(text, rgb, bold, io::stdout().is_terminal())
}

pub fn brand(text: &str) -> String {
    color(text, BRAND, true)
}
pub fn primary(text: &str) -> String {
    color(text, PRIMARY, false)
}
pub fn secondary(text: &str) -> String {
    color(text, SECONDARY, false)
}
pub fn success(text: &str) -> String {
    color(text, SUCCESS, true)
}
pub fn warning(text: &str) -> String {
    color(text, WARNING, true)
}
pub fn error(text: &str) -> String {
    color(text, ERROR, true)
}
pub fn progress(text: &str) -> String {
    color(text, PROGRESS, true)
}
pub fn option(text: &str) -> String {
    color(text, BRAND, true)
}
pub fn separator(text: &str) -> String {
    color(text, SEPARATOR, false)
}

pub fn stderr_error(text: &str) -> String {
    ansi_color(text, ERROR, true, io::stderr().is_terminal())
}

pub fn stderr_primary(text: &str) -> String {
    ansi_color(text, PRIMARY, false, io::stderr().is_terminal())
}
