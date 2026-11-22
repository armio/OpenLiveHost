//! What the audio thread hands plugins: every parameter change arrives,
//! even when a plugin can take only a few in one block.

use std::any::Any;
use std::sync::{Arc, Mutex};

use olh_core::builtin::BuiltinLoader;
use olh_core::plugin::{
    ActivateConfig, EventKind, ParamInfo, PluginDescriptor, PluginError, PluginFormat,
    PluginInstance, PluginLoader, PluginProcessor, ProcessContext,
};
use olh_core::{AudioConfig, Engine};

const PARAMS: u32 = 40;
const PER_BLOCK: usize = 4;

struct Narrow {
    descriptor: PluginDescriptor,
    seen: Arc<Mutex<Vec<Vec<u32>>>>,
}

struct NarrowProcessor {
    seen: Arc<Mutex<Vec<Vec<u32>>>>,
}

impl PluginInstance for Narrow {
    fn descriptor(&self) -> &PluginDescriptor {
        &self.descriptor
    }
    fn activate(&mut self, _: &ActivateConfig) -> Result<Box<dyn PluginProcessor>, PluginError> {
        Ok(Box::new(NarrowProcessor {
            seen: self.seen.clone(),
        }))
    }
    fn deactivate(&mut self, _: Box<dyn PluginProcessor>) {}
    fn params(&mut self) -> Vec<ParamInfo> {
        (0..PARAMS)
            .map(|id| ParamInfo::new(id, format!("P{id}")))
            .collect()
    }
    fn param_value(&mut self, _: u32) -> Option<f64> {
        Some(0.0)
    }
    fn param_text(&mut self, _: u32, _: f64) -> String {
        String::new()
    }
    fn param_changed_by_host(&mut self, _: u32, _: f64) {}
    fn save_state(&mut self) -> Result<Vec<u8>, PluginError> {
        Ok(Vec::new())
    }
    fn load_state(&mut self, _: &[u8]) -> Result<(), PluginError> {
        Ok(())
    }
}

impl PluginProcessor for NarrowProcessor {
    fn max_param_events(&self) -> usize {
        PER_BLOCK
    }
    fn process(&mut self, ctx: &mut ProcessContext<'_>) {
        let ids: Vec<u32> = ctx
            .events_in
            .iter()
            .filter_map(|e| match e.kind {
                EventKind::Param { id, .. } => Some(id),
                _ => None,
            })
            .collect();
        if let Ok(mut seen) = self.seen.try_lock() {
            seen.push(ids);
        }
    }
    fn into_any(self: Box<Self>) -> Box<dyn Any + Send> {
        self
    }
}

struct Loader(Arc<Mutex<Vec<Vec<u32>>>>);

impl PluginLoader for Loader {
    fn instantiate(
        &mut self,
        descriptor: &PluginDescriptor,
    ) -> Result<Box<dyn PluginInstance>, PluginError> {
        if descriptor.id == "test.narrow" {
            return Ok(Box::new(Narrow {
                descriptor: descriptor.clone(),
                seen: self.0.clone(),
            }));
        }
        BuiltinLoader.instantiate(descriptor)
    }
}

/// A recall that changes more parameters than a plugin's format takes in
/// one block (VST3's fixed tables): all of them arrive, over a few blocks,
/// none lost.
#[test]
fn parameter_changes_beyond_a_plugins_limit_wait_instead_of_being_lost() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut engine = Engine::new(Box::new(Loader(seen.clone())));
    let chain = engine.add_chain("Synth", 2);
    let descriptor = PluginDescriptor {
        format: PluginFormat::Clap,
        id: "test.narrow".into(),
        name: "Narrow".into(),
        vendor: String::new(),
        version: String::new(),
        category: String::new(),
        path: Default::default(),
        is_instrument: false,
        widths: None,
        widens: None,
    };
    let slot = engine.add_plugin(chain, None, &descriptor).unwrap();
    let mut rt = engine
        .start(AudioConfig {
            sample_rate: 48_000.0,
            max_block: 64,
            inputs: 2,
            outputs: 2,
        })
        .unwrap();
    for id in 0..PARAMS {
        engine.set_param(slot, id, 0.5).unwrap();
    }
    for _ in 0..(PARAMS as usize / PER_BLOCK + 4) {
        rt.begin_block(64);
        rt.process_block();
    }
    let blocks = seen.lock().unwrap().clone();
    assert!(
        blocks.iter().all(|ids| ids.len() <= PER_BLOCK),
        "{blocks:?}"
    );
    let mut all: Vec<u32> = blocks.into_iter().flatten().collect();
    all.sort();
    assert_eq!(all, (0..PARAMS).collect::<Vec<_>>());
}
