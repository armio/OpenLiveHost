//! The plugin browser.

use olh_core::{PluginDescriptor, PluginFormat};

use super::chains::grouped;
use super::kit::{self, Glyph, Kind, Pill};
use super::{theme, Action, ChainView, UiState};

use gpui_kit::{AnyElement, IntoElement};

use crate::ui::act::Frame;

const RESCAN_HINT: &str = "Look for newly installed plugins. Each new plugin is loaded once, in a \
                           separate process, to see what it contains. That can take a while; \
                           the show carries on meanwhile.";

/// The plugin list.
pub fn browser_panel(
    plugins: &[PluginDescriptor],
    chains: &[ChainView],
    state: &mut UiState,
    f: &mut Frame,
) -> AnyElement {
    let _ = (plugins, chains, state, f);
    crate::ui::kit::hint("Plugins (being ported to GPUI)").into_any_element()
}
