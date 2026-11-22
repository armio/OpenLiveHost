//! The VST3 preset file (`.vstpreset`): a header naming the plugin's class,
//! the component's and the controller's states, and a list saying where
//! each is.
//!
//! ```text
//! 'VST3'  version (i32 = 1)  class id (32 ASCII hex)  list offset (i64)
//! ...chunks...
//! 'List'  count (i32)  then per chunk: id (4 bytes)  offset (i64)  size (i64)
//! ```
//!
//! Everything is little-endian. The chunks used here are `Comp` (the
//! component state) and `Cont` (the controller state); others are kept
//! out of the way.

const HEADER: usize = 4 + 4 + 32 + 8;

/// What a preset file holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VstPreset {
    /// The class id of the plugin it is for, as 32 hexadecimal digits.
    pub class_id: String,
    pub component: Vec<u8>,
    pub controller: Option<Vec<u8>>,
}

/// Read a `.vstpreset` file.
pub fn read(data: &[u8]) -> Result<VstPreset, String> {
    let bad = |why: &str| format!("not a VST3 preset: {why}");
    if data.len() < HEADER || &data[..4] != b"VST3" {
        return Err(bad("it does not start as one"));
    }
    let class_id = std::str::from_utf8(&data[8..40])
        .map_err(|_| bad("its class id is not text"))?
        .to_string();
    let list = i64::from_le_bytes(data[40..48].try_into().expect("8 bytes")) as usize;
    let entries = data
        .get(list..)
        .ok_or_else(|| bad("its chunk list is missing"))?;
    if entries.len() < 8 || &entries[..4] != b"List" {
        return Err(bad("its chunk list is missing"));
    }
    let count = i32::from_le_bytes(entries[4..8].try_into().expect("4 bytes")).max(0) as usize;
    let mut component = None;
    let mut controller = None;
    for index in 0..count {
        let at = 8 + index * 20;
        let entry = entries
            .get(at..at + 20)
            .ok_or_else(|| bad("its chunk list is cut short"))?;
        let offset = i64::from_le_bytes(entry[4..12].try_into().expect("8 bytes")) as usize;
        let size = i64::from_le_bytes(entry[12..20].try_into().expect("8 bytes")) as usize;
        let chunk = data
            .get(offset..offset.saturating_add(size))
            .ok_or_else(|| bad("a chunk lies outside the file"))?
            .to_vec();
        match &entry[..4] {
            b"Comp" => component = Some(chunk),
            b"Cont" => controller = Some(chunk),
            _ => {}
        }
    }
    Ok(VstPreset {
        class_id,
        component: component.ok_or_else(|| bad("it holds no component state"))?,
        controller,
    })
}

/// Write a `.vstpreset` file.
pub fn write(preset: &VstPreset) -> Vec<u8> {
    let mut class_id = [b'0'; 32];
    for (to, from) in class_id.iter_mut().zip(preset.class_id.bytes()) {
        *to = from;
    }
    let mut chunks: Vec<(&[u8; 4], &[u8])> = vec![(b"Comp", &preset.component)];
    if let Some(controller) = &preset.controller {
        chunks.push((b"Cont", controller));
    }
    let data_size: usize = chunks.iter().map(|(_, c)| c.len()).sum();
    let list = HEADER + data_size;
    let mut out = Vec::with_capacity(list + 8 + chunks.len() * 20);
    out.extend_from_slice(b"VST3");
    out.extend_from_slice(&1i32.to_le_bytes());
    out.extend_from_slice(&class_id);
    out.extend_from_slice(&(list as i64).to_le_bytes());
    let mut entries = Vec::new();
    for (id, chunk) in &chunks {
        entries.push((*id, out.len(), chunk.len()));
        out.extend_from_slice(chunk);
    }
    out.extend_from_slice(b"List");
    out.extend_from_slice(&(entries.len() as i32).to_le_bytes());
    for (id, offset, size) in entries {
        out.extend_from_slice(id);
        out.extend_from_slice(&(offset as i64).to_le_bytes());
        out.extend_from_slice(&(size as i64).to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_preset_reads_back_as_it_was_written() {
        let preset = VstPreset {
            class_id: "0123456789ABCDEF0123456789ABCDEF".into(),
            component: vec![1, 2, 3, 4],
            controller: Some(vec![9, 8]),
        };
        let bytes = write(&preset);
        assert_eq!(&bytes[..4], b"VST3");
        assert_eq!(read(&bytes).unwrap(), preset);
        let plain = VstPreset {
            controller: None,
            ..preset
        };
        assert_eq!(read(&write(&plain)).unwrap(), plain);
    }

    #[test]
    fn chunks_it_does_not_know_are_passed_over() {
        // An 'Info' chunk before the component, as some hosts write.
        let mut out = Vec::new();
        out.extend_from_slice(b"VST3");
        out.extend_from_slice(&1i32.to_le_bytes());
        out.extend_from_slice(&[b'A'; 32]);
        let list_at = out.len();
        out.extend_from_slice(&0i64.to_le_bytes());
        let info = out.len();
        out.extend_from_slice(b"<xml/>");
        let comp = out.len();
        out.extend_from_slice(&[7, 7]);
        let list = out.len();
        out[list_at..list_at + 8].copy_from_slice(&(list as i64).to_le_bytes());
        out.extend_from_slice(b"List");
        out.extend_from_slice(&2i32.to_le_bytes());
        for (id, offset, size) in [(b"Info", info, 6usize), (b"Comp", comp, 2)] {
            out.extend_from_slice(id);
            out.extend_from_slice(&(offset as i64).to_le_bytes());
            out.extend_from_slice(&(size as i64).to_le_bytes());
        }
        let preset = read(&out).unwrap();
        assert_eq!(preset.component, vec![7, 7]);
        assert_eq!(preset.controller, None);
    }

    #[test]
    fn what_is_not_a_preset_says_so() {
        assert!(read(b"hello").is_err());
        let mut cut = write(&VstPreset {
            class_id: "A".repeat(32),
            component: vec![1],
            controller: None,
        });
        cut.truncate(cut.len() - 4);
        assert!(read(&cut).is_err());
    }
}
