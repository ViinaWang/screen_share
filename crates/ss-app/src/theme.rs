//! App palettes: a deep-gray dark theme (window chrome `#252525`, near-black content wells) and a
//! matching light theme. Unlisted tokens fall back to gpui-component's defaults.

use std::rc::Rc;

use gpui_kit::component::{ActiveTheme, Theme, ThemeConfig};
use gpui_kit::{App, Hsla, rgb};

const DARK: &str = r##"{
  "name": "Screen Share Deep Gray",
  "mode": "dark",
  "colors": {
    "primary.background": "#f2f2f2",
    "primary.foreground": "#171717",
    "primary.hover.background": "#ffffff",
    "primary.active.background": "#d9d9d9",
    "button.primary.background": "#f2f2f2",
    "button.primary.foreground": "#171717",
    "button.primary.hover.background": "#ffffff",
    "button.primary.active.background": "#d9d9d9",
    "background": "#252525",
    "foreground": "#f2f2f2",
    "muted.background": "#2c2c2c",
    "muted.foreground": "#a3a3a3",
    "secondary.background": "#2e2e2e",
    "secondary.hover.background": "#363636",
    "secondary.active.background": "#2a2a2a",
    "secondary.foreground": "#f2f2f2",
    "accent.background": "#333333",
    "accent.foreground": "#fafafa",
    "border": "#333333",
    "input.border": "#3b3b3b",
    "ring": "#5c5c5c",
    "window.border": "#333333",
    "title_bar.background": "#252525",
    "title_bar.border": "#2f2f2f",
    "tab_bar.background": "#1d1d1d",
    "tab_bar.segmented.background": "#1d1d1d",
    "tab.background": "#00000000",
    "tab.active.background": "#333333",
    "tab.foreground": "#a3a3a3",
    "tab.active.foreground": "#fafafa",
    "list.background": "#252525",
    "list.even.background": "#2a2a2a66",
    "list.head.background": "#2a2a2a",
    "table.background": "#252525",
    "popover.background": "#2b2b2b",
    "popover.foreground": "#f2f2f2",
    "group_box.background": "#252525",
    "accordion.background": "#252525",
    "description_list_label.background": "#2c2c2c",
    "sidebar.background": "#1d1d1d",
    "sidebar.border": "#333333",
    "skeleton.background": "#2c2c2c",
    "switch.background": "#454545",
    "scrollbar.thumb.background": "#4a4a4ae6",
    "scrollbar.thumb.hover.background": "#5a5a5a",
    "status_bar.background": "#252525",
    "status_bar.border": "#2f2f2f"
  }
}"##;

const LIGHT: &str = r##"{
  "name": "Screen Share Light",
  "mode": "light",
  "colors": {
    "primary.background": "#171717",
    "primary.foreground": "#fafafa",
    "primary.hover.background": "#2a2a2a",
    "primary.active.background": "#0a0a0a",
    "button.primary.background": "#171717",
    "button.primary.foreground": "#fafafa",
    "button.primary.hover.background": "#2a2a2a",
    "button.primary.active.background": "#0a0a0a",
    "background": "#f3f3f4",
    "muted.background": "#eaeaeb",
    "secondary.background": "#e9e9eb",
    "secondary.hover.background": "#e1e1e3",
    "secondary.active.background": "#dcdcde",
    "accent.background": "#e4e4e7",
    "border": "#dedee1",
    "input.border": "#d1d1d6",
    "window.border": "#d4d4d8",
    "title_bar.background": "#f3f3f4",
    "title_bar.border": "#e4e4e7",
    "tab_bar.background": "#e7e7e9",
    "tab_bar.segmented.background": "#e7e7e9",
    "tab.active.background": "#ffffff",
    "list.background": "#f3f3f4",
    "table.background": "#f3f3f4",
    "popover.background": "#ffffff",
    "group_box.background": "#f3f3f4",
    "accordion.background": "#f3f3f4",
    "status_bar.background": "#f3f3f4",
    "status_bar.border": "#e4e4e7"
  }
}"##;

/// Registers both palettes as the app's light/dark themes (call after `gpui_kit::init`).
pub fn install(cx: &mut App) {
    let parse = |json: &str| Rc::new(serde_json::from_str::<ThemeConfig>(json).expect("built-in theme JSON"));
    let theme = Theme::global_mut(cx);
    theme.dark_theme = parse(DARK);
    theme.light_theme = parse(LIGHT);
}

/// Background of content wells (lists, tables, log) — darker than the chrome in dark mode,
/// white in light mode, like the text panels of the Translator app.
pub fn well(cx: &App) -> Hsla {
    if cx.theme().is_dark() { rgb(0x0c0c0c).into() } else { rgb(0xffffff).into() }
}
