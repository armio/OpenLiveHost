//! What the audio thread hands plugins: every parameter change arrives,
//! even when a plugin can take only a few in one block.

use std::any::Any;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use olh_core::builtin::BuiltinLoader;
use olh_core::plugin::{
    ActivateConfig, EventKind, ParamInfo, PluginDescriptor, PluginError, PluginEvent, PluginFormat,
    PluginInstance, PluginLoader, PluginProcessor, ProcessContext,
};
use olh_core::{AudioConfig, Engine};

const PARAMS: u32 = 40;
const PER_BLOCK: usize = 4;

struct Narrow {
    descriptor: PluginDescriptor,
    seen: Arc<Mutex<Vec<Vec<u32>>>>,
    restart: Arc<AtomicBool>,
}

struct NarrowProcessor {
    seen: Arc<Mutex<Vec<Vec<u32>>>>,
    waiting: Arc<AtomicBool>,
}

impl PluginInstance for Narrow {
    fn descriptor(&self) -> &PluginDescriptor {
        &self.descriptor
    }
    fn activate(&mut self, _: &ActivateConfig) -> Result<Box<dyn PluginProcessor>, PluginError> {
        Ok(Box::new(NarrowProcessor {
            seen: self.seen.clone(),
            waiting: self.restart.clone(),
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
    fn idle(&mut self, events: &mut Vec<PluginEvent>) {
        if self.restart.swap(false, Ordering::SeqCst) {
            events.push(PluginEvent::RestartRequested);
        }
    }
}

impl PluginProcessor for NarrowProcessor {
    fn max_param_events(&self) -> usize {
        PER_BLOCK
    }
    fn has_waiting_input(&self) -> bool {
        self.waiting.load(Ordering::SeqCst)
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

struct Loader(Arc<Mutex<Vec<Vec<u32>>>>, Arc<AtomicBool>);

impl PluginLoader for Loader {
    fn instantiate(
        &mut self,
        descriptor: &PluginDescriptor,
    ) -> Result<Box<dyn PluginInstance>, PluginError> {
        if descriptor.id == "test.narrow" {
            return Ok(Box::new(Narrow {
                descriptor: descriptor.clone(),
                seen: self.0.clone(),
                restart: self.1.clone(),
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
    let mut engine = Engine::new(Box::new(Loader(seen.clone(), Arc::default())));
    let chain = engine.add_chain("Synth", 2);
    let descriptor = narrow();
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

fn narrow() -> PluginDescriptor {
    PluginDescriptor {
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
    }
}

/// A plugin restarts (a sidechain connected by the same snapshot recall,
/// or the plugin asks to) while parameter changes are still on their way
/// to it: they reach it after the restart, rather than being lost while
/// its editor shows them.
#[test]
fn parameter_changes_survive_a_plugin_restart() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let restart = Arc::new(AtomicBool::new(false));
    let mut engine = Engine::new(Box::new(Loader(seen.clone(), restart.clone())));
    let chain = engine.add_chain("Synth", 2);
    let slot = engine.add_plugin(chain, None, &narrow()).unwrap();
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
    // It restarts before the audio thread has taken them.
    restart.store(true, Ordering::SeqCst);
    engine.idle();
    for _ in 0..40 {
        rt.begin_block(64);
        rt.process_block();
        engine.idle();
    }
    assert!(engine.slot(slot).unwrap().is_active());
    let mut all: Vec<u32> = seen.lock().unwrap().iter().flatten().copied().collect();
    all.sort();
    all.dedup();
    assert_eq!(all, (0..PARAMS).collect::<Vec<_>>());
}

/// A bypassed VST3 plugin whose own editor is being used: its edits reach
/// its processing as they are made, instead of piling up until it is
/// engaged. With nothing waiting, a bypassed plugin whose tail has died (it
/// is fed silence for five seconds) is not processed.
#[test]
fn a_bypassed_plugin_with_editor_edits_waiting_is_still_processed() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let waiting = Arc::new(AtomicBool::new(false));
    let mut engine = Engine::new(Box::new(Loader(seen.clone(), waiting.clone())));
    let chain = engine.add_chain("Fx", 2);
    let slot = engine.add_plugin(chain, None, &narrow()).unwrap();
    let mut rt = engine
        .start(AudioConfig {
            sample_rate: 48_000.0,
            max_block: 64,
            inputs: 2,
            outputs: 2,
        })
        .unwrap();
    engine.set_bypass(slot, true).unwrap();
    // Past the bypass fade, and five seconds of silence from it.
    for _ in 0..(48_000 * 6 / 64) {
        rt.begin_block(64);
        rt.process_block();
    }
    let before = seen.lock().unwrap().len();
    for _ in 0..10 {
        rt.begin_block(64);
        rt.process_block();
    }
    assert_eq!(seen.lock().unwrap().len(), before, "skipped while bypassed");
    waiting.store(true, Ordering::SeqCst);
    for _ in 0..10 {
        rt.begin_block(64);
        rt.process_block();
    }
    assert_eq!(
        seen.lock().unwrap().len(),
        before + 10,
        "processed with edits waiting"
    );
}
