//! Keeps an audio stream and the engine in step: the engine is only ever
//! started with the configuration of the stream that will drive it.

use crate::{AudioStream, DeviceInfo, StreamInfo, StreamRequest, NULL_DEVICE_ID};
use olh_core::Engine;

pub struct AudioManager {
    stream: Option<Box<dyn AudioStream>>,
    request: StreamRequest,
    devices: Vec<DeviceInfo>,
    /// The last request that started as asked (not on the null driver in
    /// its place): where to go back to when a new one fails.
    last_working: Option<StreamRequest>,
}

/// Why audio could not be restarted as asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RestartError {
    /// A device asked for is not there. Nothing was stopped: audio goes on
    /// as it was.
    Missing(String),
    /// The device was there but would not start. Audio runs on the null
    /// driver in its place: nothing is heard.
    Failed(String),
}

impl std::fmt::Display for RestartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing(device) => write!(f, "{device} is not connected"),
            Self::Failed(reason) => f.write_str(reason),
        }
    }
}

impl AudioManager {
    pub fn new(request: StreamRequest) -> Self {
        Self {
            stream: None,
            request,
            devices: crate::devices(),
            last_working: None,
        }
    }

    /// The last request that started as asked, if any did.
    pub fn last_working(&self) -> Option<&StreamRequest> {
        self.last_working.as_ref()
    }

    /// Whether what runs now is what was asked for, rather than the null
    /// driver standing in for a device that would not start.
    pub fn running_as_asked(&self) -> bool {
        self.stream.is_some() && self.last_working.as_ref() == Some(&self.request)
    }

    /// The first device `request` names that is not connected, looking
    /// again at what is.
    pub fn missing_device(&mut self, request: &StreamRequest) -> Option<String> {
        self.refresh_devices();
        [&request.input, &request.output]
            .into_iter()
            .flatten()
            .find(|id| !self.devices.iter().any(|d| &d.id == *id))
            .cloned()
    }

    /// Restart audio with `request`, but only once its devices are known to
    /// be there: a device that is missing leaves audio running as it was.
    /// If the device then fails to start, audio runs on the null driver and
    /// [`last_working`](Self::last_working) says where to go back to.
    pub fn restart(
        &mut self,
        engine: &mut Engine,
        request: StreamRequest,
    ) -> Result<(), RestartError> {
        if let Some(device) = self.missing_device(&request) {
            return Err(RestartError::Missing(device));
        }
        self.start(engine, request).map_err(RestartError::Failed)
    }

    pub fn request(&self) -> &StreamRequest {
        &self.request
    }

    pub fn devices(&self) -> &[DeviceInfo] {
        &self.devices
    }

    pub fn refresh_devices(&mut self) {
        self.devices = crate::devices();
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
        let prepared = crate::prepare(request).map_err(|e| e.to_string())?;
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
            Ok(()) => {
                self.last_working = Some(request);
                Ok(())
            }
            Err(err) => {
                let fallback = StreamRequest {
                    sample_rate: request.sample_rate,
                    buffer_size: request.buffer_size,
                    ..StreamRequest::device(NULL_DEVICE_ID)
                };
                if let Err(fallback_err) = self.try_start(engine, &fallback) {
                    log::error!("even the null driver failed: {fallback_err}");
                }
                Err(err)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use olh_core::builtin::BuiltinLoader;

    fn null() -> StreamRequest {
        StreamRequest {
            sample_rate: Some(48_000.0),
            buffer_size: Some(128),
            ..StreamRequest::device(NULL_DEVICE_ID)
        }
    }

    #[test]
    fn a_device_that_is_gone_leaves_audio_as_it_was() {
        let mut engine = Engine::new(Box::new(BuiltinLoader));
        let mut audio = AudioManager::new(null());
        audio.start(&mut engine, null()).unwrap();
        assert!(audio.running_as_asked());

        // The interface was unplugged between choosing it and restarting.
        let gone = StreamRequest {
            output: Some("unplugged-interface".into()),
            ..null()
        };
        assert_eq!(
            audio.restart(&mut engine, gone),
            Err(RestartError::Missing("unplugged-interface".into()))
        );
        // Nothing was stopped, and what ran before is still what is asked.
        assert_eq!(audio.request(), &null());
        assert!(audio.running_as_asked());
        assert_eq!(
            audio.info().map(|i| i.device_id.as_str()),
            Some(NULL_DEVICE_ID)
        );
        assert_eq!(audio.last_working(), Some(&null()));
    }

    #[test]
    fn a_failed_start_keeps_the_way_back() {
        let mut engine = Engine::new(Box::new(BuiltinLoader));
        let mut audio = AudioManager::new(null());
        audio.start(&mut engine, null()).unwrap();
        let broken = StreamRequest {
            output: Some("broken".into()),
            ..null()
        };
        // Started without the check, as at launch: the null driver stands
        // in, and the request that worked is kept to go back to.
        assert!(audio.start(&mut engine, broken.clone()).is_err());
        assert_eq!(audio.request(), &broken);
        assert!(!audio.running_as_asked());
        assert!(audio.info().is_some(), "the null driver runs in its place");
        assert_eq!(audio.last_working(), Some(&null()));
    }
}
