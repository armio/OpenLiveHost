//! Updates, through Sparkle (sparkle-project.org), the updater most Mac
//! apps outside the App Store use.
//!
//! `packaging/macos/build-app.sh` puts `Sparkle.framework` in the app
//! bundle, with the address of the update feed and the public half of the
//! key updates are signed with in its Info.plist. The framework is loaded
//! when the app starts, not linked: a build without it (a debug build, any
//! build before the signing key exists, Linux) simply has no updater.
//!
//! Sparkle never checks on a schedule here and never installs by itself: a
//! show must not be interrupted. The app asks it to look once as it opens
//! (unless that is turned off in Setup), and *Check for Updates…* in the
//! application menu looks at once. When there is a new version Sparkle shows
//! what is new and offers to install it, which restarts the app.

/// The updater, when this build has one.
pub struct Updater {
    #[cfg(target_os = "macos")]
    controller: objc2::rc::Retained<objc2::runtime::AnyObject>,
}

impl Updater {
    /// Start Sparkle, if the app bundle carries it and is set up for it.
    pub fn start() -> Result<Updater, String> {
        #[cfg(target_os = "macos")]
        {
            mac::start()
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err("updates are only offered on macOS".into())
        }
    }

    /// Look for a new version now, and say so either way.
    pub fn check_now(&self) {
        #[cfg(target_os = "macos")]
        mac::check_now(self);
    }

    /// Look for a new version quietly: only a new version is shown.
    pub fn check_quietly(&self) {
        #[cfg(target_os = "macos")]
        mac::check_quietly(self);
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use objc2::msg_send;
    use objc2::rc::{Allocated, Retained};
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2_foundation::{NSBundle, NSString};

    use super::Updater;

    pub fn start() -> Result<Updater, String> {
        let main = NSBundle::mainBundle();
        for key in ["SUFeedURL", "SUPublicEDKey"] {
            if main
                .objectForInfoDictionaryKey(&NSString::from_str(key))
                .is_none()
            {
                return Err(format!("this build has no {key}"));
            }
        }
        let frameworks = main
            .privateFrameworksPath()
            .ok_or("the app has no Frameworks folder")?;
        let path = format!("{frameworks}/Sparkle.framework");
        let sparkle = NSBundle::bundleWithPath(&NSString::from_str(&path))
            .ok_or_else(|| format!("{path} is missing"))?;
        // SAFETY: loading the framework the build put in the app's own
        // bundle runs its initializers; Sparkle's are safe to run here.
        if !unsafe { sparkle.load() } {
            return Err(format!("{path} could not be loaded"));
        }
        let class = AnyClass::get(c"SPUStandardUpdaterController")
            .ok_or("Sparkle has no SPUStandardUpdaterController")?;
        let none: Option<&AnyObject> = None;
        // SAFETY: the documented initializer, on the main thread (where the
        // app starts), with no delegates.
        let controller: Option<Retained<AnyObject>> = unsafe {
            let allocated: Allocated<AnyObject> = msg_send![class, alloc];
            msg_send![
                allocated,
                initWithStartingUpdater: true,
                updaterDelegate: none,
                userDriverDelegate: none
            ]
        };
        let controller = controller.ok_or("Sparkle's updater did not start")?;
        Ok(Updater { controller })
    }

    pub fn check_now(updater: &Updater) {
        let none: Option<&AnyObject> = None;
        // SAFETY: an action method of the controller, on the main thread.
        unsafe {
            let _: () = msg_send![&*updater.controller, checkForUpdates: none];
        }
    }

    pub fn check_quietly(updater: &Updater) {
        // SAFETY: the controller's updater, asked on the main thread.
        unsafe {
            let sparkle: Option<Retained<AnyObject>> = msg_send![&*updater.controller, updater];
            if let Some(sparkle) = sparkle {
                let _: () = msg_send![&*sparkle, checkForUpdatesInBackground];
            }
        }
    }
}
