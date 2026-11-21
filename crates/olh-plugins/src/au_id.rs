//! Platform-independent pieces of Audio Unit hosting: component identifiers
//! and channel-layout negotiation. Kept free of macOS APIs so they are
//! tested on every platform.

use olh_core::plugin::Widths;

/// Pack four ASCII bytes into an `OSType`.
pub const fn fourcc(code: &[u8; 4]) -> u32 {
    ((code[0] as u32) << 24) | ((code[1] as u32) << 16) | ((code[2] as u32) << 8) | code[3] as u32
}

pub const TYPE_EFFECT: u32 = fourcc(b"aufx");
pub const TYPE_MUSIC_EFFECT: u32 = fourcc(b"aumf");
pub const TYPE_INSTRUMENT: u32 = fourcc(b"aumu");
pub const TYPE_GENERATOR: u32 = fourcc(b"augn");

/// Component types the host offers in its plugin list.
pub const HOSTED_TYPES: [u32; 4] = [
    TYPE_EFFECT,
    TYPE_MUSIC_EFFECT,
    TYPE_INSTRUMENT,
    TYPE_GENERATOR,
];

/// Render one `OSType` for use in a plugin id.
///
/// Printable codes are written as their four characters (`aufx`). Anything
/// else — and codes containing the `:` separator — is written as `#` plus
/// eight hex digits so that every code round-trips.
fn code_to_string(code: u32) -> String {
    let bytes = code.to_be_bytes();
    let printable = bytes
        .iter()
        .all(|b| (0x20..0x7F).contains(b) && *b != b':' && *b != b'#');
    if printable {
        bytes.iter().map(|b| *b as char).collect()
    } else {
        format!("#{code:08x}")
    }
}

fn string_to_code(text: &str) -> Option<u32> {
    if let Some(hex) = text.strip_prefix('#') {
        return (hex.len() == 8)
            .then(|| u32::from_str_radix(hex, 16).ok())
            .flatten();
    }
    let bytes: [u8; 4] = text.as_bytes().try_into().ok()?;
    Some(u32::from_be_bytes(bytes))
}

/// The plugin id of an Audio Unit: `type:subtype:manufacturer`.
pub fn encode_id(component_type: u32, subtype: u32, manufacturer: u32) -> String {
    format!(
        "{}:{}:{}",
        code_to_string(component_type),
        code_to_string(subtype),
        code_to_string(manufacturer)
    )
}

/// Inverse of [`encode_id`].
pub fn parse_id(id: &str) -> Option<(u32, u32, u32)> {
    let mut parts = id.split(':');
    let component_type = string_to_code(parts.next()?)?;
    let subtype = string_to_code(parts.next()?)?;
    let manufacturer = string_to_code(parts.next()?)?;
    parts
        .next()
        .is_none()
        .then_some((component_type, subtype, manufacturer))
}

/// Format a component version (`0xMMMMmmbb`) as `major.minor.bugfix`.
pub fn version_string(version: u32) -> String {
    format!(
        "{}.{}.{}",
        version >> 16,
        (version >> 8) & 0xFF,
        version & 0xFF
    )
}

/// Split a component name of the form `Manufacturer: Plugin` into
/// `(vendor, name)`.
pub fn split_name(full: &str) -> (String, String) {
    match full.split_once(':') {
        Some((vendor, name)) if !name.trim().is_empty() => {
            (vendor.trim().to_string(), name.trim().to_string())
        }
        _ => (String::new(), full.trim().to_string()),
    }
}

/// Does an `AUChannelInfo` entry allow `inputs` → `outputs` channels?
///
/// The encoding follows Apple's rules for `kAudioUnitProperty_SupportedNumChannels`:
/// * `(-1, -1)`: any number of channels, as long as input equals output
/// * `(-1, -2)` / `(-2, -1)`: any number in, any number out
/// * `-1` on one side: any count on that side
/// * `-n` (n ≥ 2) on one side: any count up to `n` on that side
/// * otherwise the exact count
pub fn config_matches(entry: (i16, i16), inputs: usize, outputs: usize) -> bool {
    let (ei, eo) = entry;
    if ei == -1 && eo == -1 {
        return inputs == outputs;
    }
    if (ei == -1 && eo == -2) || (ei == -2 && eo == -1) {
        return true;
    }
    let side = |e: i16, n: usize| match e {
        -1 => true,
        e if e < -1 => n <= (-(e as i32)) as usize,
        e => e as usize == n,
    };
    side(ei, inputs) && side(eo, outputs)
}

/// The main-bus layout a plugin has on a chain `chain_channels` wide: the
/// chain's width in and out, or only out for a plugin with no input (an
/// instrument, a generator). A plugin runs at its chain's width or not at
/// all.
pub fn layout_for(chain_channels: usize, has_input: bool) -> (usize, usize) {
    let n = chain_channels.max(1);
    (if has_input { n } else { 0 }, n)
}

/// The layout to configure on a chain `chain_channels` wide, if the
/// plugin's published list allows it. An empty `supported` list means the
/// plugin did not publish one; the layout is then worth trying.
pub fn choose_channels(
    supported: &[(i16, i16)],
    chain_channels: usize,
    has_input: bool,
) -> Option<(usize, usize)> {
    choose_layout(supported, chain_channels, chain_channels, has_input)
}

/// Like [`choose_channels`] for `input_channels` in and `chain_channels`
/// out: one in for the plugin that widens a mono-in chain. A plugin with no
/// input has none either way.
pub fn choose_layout(
    supported: &[(i16, i16)],
    input_channels: usize,
    chain_channels: usize,
    has_input: bool,
) -> Option<(usize, usize)> {
    let (inputs, outputs) = layout_for(chain_channels, has_input);
    let inputs = if has_input {
        input_channels.clamp(1, inputs)
    } else {
        0
    };
    (supported.is_empty()
        || supported
            .iter()
            .any(|e| config_matches(*e, inputs, outputs)))
    .then_some((inputs, outputs))
}

/// Whether a plugin's published list allows one channel in and two out;
/// `None` if it did not publish one. A plugin with no input never does.
pub fn widens_from_supported(supported: &[(i16, i16)], has_input: bool) -> Option<bool> {
    if !has_input {
        return Some(false);
    }
    if supported.is_empty() {
        return None;
    }
    Some(supported.iter().any(|e| config_matches(*e, 1, 2)))
}

/// The chain widths a plugin's published list allows; `None` if it did not
/// publish one, so they have to be found by trying.
pub fn widths_from_supported(supported: &[(i16, i16)], has_input: bool) -> Option<Widths> {
    if supported.is_empty() {
        return None;
    }
    Some(Widths::probe(|n| {
        choose_channels(supported, n, has_input).is_some()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip() {
        let id = encode_id(fourcc(b"aufx"), fourcc(b"dely"), fourcc(b"appl"));
        assert_eq!(id, "aufx:dely:appl");
        assert_eq!(
            parse_id(&id),
            Some((fourcc(b"aufx"), fourcc(b"dely"), fourcc(b"appl")))
        );

        // Spaces and symbols are fine as characters.
        let id = encode_id(fourcc(b"aumu"), fourcc(b"dls "), fourcc(b"-NI-"));
        assert_eq!(id, "aumu:dls :-NI-");
        assert_eq!(parse_id(&id).unwrap().1, fourcc(b"dls "));

        // Non-printable codes and the separator fall back to hex.
        for code in [
            0u32,
            0x0102_0304,
            fourcc(b"a:bc"),
            fourcc(b"#abc"),
            0xFFFF_FFFF,
        ] {
            let id = encode_id(code, code, code);
            assert_eq!(parse_id(&id), Some((code, code, code)), "{id}");
        }

        assert_eq!(parse_id("aufx:dely"), None);
        assert_eq!(parse_id("aufx:dely:appl:x"), None);
        assert_eq!(parse_id("aufx:del:appl"), None);
        assert_eq!(parse_id("aufx:#12:appl"), None);
        assert_eq!(parse_id(""), None);
    }

    #[test]
    fn versions_and_names() {
        assert_eq!(version_string(0x0001_0203), "1.2.3");
        assert_eq!(version_string(0x000A_0000), "10.0.0");
        assert_eq!(
            split_name("Apple: AUDelay"),
            ("Apple".to_string(), "AUDelay".to_string())
        );
        assert_eq!(
            split_name("FabFilter: Pro-Q 3: Extra"),
            ("FabFilter".to_string(), "Pro-Q 3: Extra".to_string())
        );
        assert_eq!(
            split_name("NoVendor"),
            (String::new(), "NoVendor".to_string())
        );
        assert_eq!(split_name("Odd:"), (String::new(), "Odd:".to_string()));
    }

    #[test]
    fn channel_info_rules() {
        assert!(config_matches((-1, -1), 2, 2));
        assert!(!config_matches((-1, -1), 1, 2));
        assert!(config_matches((-1, -2), 1, 6));
        assert!(config_matches((-2, -1), 3, 1));
        assert!(config_matches((1, 2), 1, 2));
        assert!(!config_matches((1, 2), 2, 2));
        assert!(config_matches((-1, 2), 5, 2));
        assert!(!config_matches((-1, 2), 5, 1));
        assert!(config_matches((0, 2), 0, 2));
        assert!(config_matches((-8, -8), 6, 4));
        assert!(!config_matches((-8, -8), 9, 4));
    }

    #[test]
    fn a_plugin_runs_at_the_chain_width_or_not_at_all() {
        // A normal effect on a stereo chain, and on an 8-channel one.
        assert_eq!(choose_channels(&[(-1, -1)], 2, true), Some((2, 2)));
        assert_eq!(choose_channels(&[(-1, -1)], 8, true), Some((8, 8)));
        // A mono-only effect is not put on a stereo chain, nor a stereo-only
        // one on a mono chain: nothing is summed or spread.
        assert_eq!(choose_channels(&[(1, 1)], 2, true), None);
        assert_eq!(choose_channels(&[(2, 2)], 1, true), None);
        // Mono in, stereo out has no chain it fits.
        assert_eq!(choose_channels(&[(1, 2)], 2, true), None);
        assert_eq!(choose_channels(&[(1, 2)], 1, true), None);
        // An instrument never gets an input, and its output is the chain's.
        assert_eq!(choose_channels(&[(0, 2)], 2, false), Some((0, 2)));
        assert_eq!(choose_channels(&[(0, 2)], 1, false), None);
        // No published list: the chain's width is worth trying.
        assert_eq!(choose_channels(&[], 4, true), Some((4, 4)));
        assert_eq!(choose_channels(&[], 4, false), Some((0, 4)));
    }

    #[test]
    fn mono_in_stereo_out_is_one_published_layout_among_others() {
        // A mono-to-stereo reverb, a symmetric effect, one that takes
        // anything, and an instrument.
        assert_eq!(widens_from_supported(&[(1, 2), (2, 2)], true), Some(true));
        assert_eq!(widens_from_supported(&[(-1, -1)], true), Some(false));
        assert_eq!(widens_from_supported(&[(-1, -2)], true), Some(true));
        assert_eq!(widens_from_supported(&[(0, 2)], false), Some(false));
        assert_eq!(widens_from_supported(&[], true), None);
        assert_eq!(choose_layout(&[(1, 2), (2, 2)], 1, 2, true), Some((1, 2)));
        assert_eq!(choose_layout(&[(-1, -1)], 1, 2, true), None);
        // An instrument at the stereo point still has no input.
        assert_eq!(choose_layout(&[(0, 2)], 1, 2, false), Some((0, 2)));
    }

    #[test]
    fn published_lists_become_widths() {
        let widths = |list: &[(i16, i16)], has_input| widths_from_supported(list, has_input);
        assert_eq!(widths(&[(-1, -1)], true), Some(Widths::ANY));
        assert_eq!(widths(&[(2, 2)], true), Some(Widths::of([2])));
        assert_eq!(widths(&[(1, 1), (2, 2)], true), Some(Widths::of([1, 2])));
        assert_eq!(widths(&[(1, 2)], true), Some(Widths::NONE));
        assert_eq!(widths(&[(-8, -8)], true), Some(Widths::of(1..=8)));
        assert_eq!(widths(&[(0, 2)], false), Some(Widths::of([2])));
        assert_eq!(widths(&[(0, -1)], false), Some(Widths::ANY));
        assert_eq!(widths(&[], true), None, "not published: found by trying");
    }
}
