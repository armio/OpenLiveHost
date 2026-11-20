//! Keeps an audio stream and the engine in step: the engine is only ever
//! started with the configuration of the stream that will drive it.

use olh_audio::{AudioStream, DeviceInfo, StreamInfo, StreamRequest, NULL_DEVICE_ID};
use olh_core::Engine;

pub struct AudioManager {
    stream: Option<Box<dyn AudioStream>>,
    request: StreamRequest,
    devices: Vec<DeviceInfo>,
}

impl AudioManager {
    pub fn new(request: StreamRequest) -> Self {
        Self {
            stream: None,
            request,
            devices: olh_audio::devices(),
        }
    }

    pub fn request(&self) -> &StreamRequest {
        &self.request
    }

    pub fn devices(&self) -> &[DeviceInfo] {
        &self.devices
    }

    pub fn refresh_devices(&mut self) {
        self.devices = olh_audio::devices();
    }

    pub fn info(&self) -> Option<&StreamInfo> {
        self.stream.as_ref().map(|s| s.info())
    }

    pub fn xruns(&self) -> u64 {
        self.stream.as_ref().map_or(0, |s| s.xruns())
    }

    /// Why the running stream can no longer continue, if so.
    pub fn failure(&self) -> Option<String> {
        self.stream.as_ref().and_then(|s| s.failure())
    }

    /// Stop audio and deactivate the engine.
    pub fn stop(&mut self, engine: &mut Engine) {
        // Dropping the stream stops the device and releases the engine's
        // processor; only then can the engine be stopped.
        self.stream = None;
        if let Err(err) = engine.stop() {
            log::error!("engine did not stop cleanly: {err}");
        }
    }

    fn try_start(&mut self, engine: &mut Engine, request: &StreamRequest) -> Result<(), String> {
        let prepared = olh_audio::prepare(request).map_err(|e| e.to_string())?;
        let processor = engine
            .start(prepared.info().engine_config())
            .map_err(|e| e.to_string())?;
        match prepared.start(processor) {
            Ok(stream) => {
                self.stream = Some(stream);
                Ok(())
            }
            Err(err) => {
                // The processor was consumed by the failed start.
                let _ = engine.stop();
                Err(err.to_string())
            }
        }
    }

    /// (Re)start audio with `request`. If the device cannot be opened the
    /// engine keeps running on the null driver, and the problem is returned
    /// so it can be shown.
    pub fn start(&mut self, engine: &mut Engine, request: StreamRequest) -> Result<(), String> {
        self.stop(engine);
        self.request = request.clone();
        match self.try_start(engine, &request) {
            Ok(()) => Ok(()),
            Err(err) => {
                let fallback = StreamRequest {
                    device: Some(NULL_DEVICE_ID.to_string()),
                    sample_rate: request.sample_rate,
                    buffer_size: request.buffer_size,
                };
                if let Err(fallback_err) = self.try_start(engine, &fallback) {
                    log::error!("even the null driver failed: {fallback_err}");
                }
                Err(err)
            }
        }
    }
}
