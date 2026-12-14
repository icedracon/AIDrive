// The embedding API: an app that embeds AIDrive Desktop calls
// `aidrive_desktop::run` with its own Tauri context (name, identifier, icons)
// and an `Extension`. An extension can add supervised services, create extra
// windows (for example a click-through, always-on-top overlay), and receive a
// feed of domain-tagged events plus the signals an overlay must respect.
// AIDrive Desktop itself runs with `NoExtension`.
use crate::{
    stack::{Config, Paths},
    supervisor::Service,
};
use serde::Serialize;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tauri::AppHandle;

// What an event is about, so each overlay can follow only its own domains.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Domain {
    Security,
    Review,
    Approval,
    Outage,
    Activity,
    Goal,
    Handoff,
    File,
}

#[derive(Clone, Debug, Serialize)]
pub struct Event {
    pub domain: Domain,
    // A short machine name, such as "services_failing" or "handoff_arrived".
    pub kind: String,
    // One line for people.
    pub summary: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Signals {
    // A full-screen app, game or presentation is in front.
    pub fullscreen: bool,
    // The owner turned on "Quiet mode" in the tray.
    pub quiet: bool,
}

pub trait Extension: Send + Sync + 'static {
    // Started after the core services, in this order, once those are healthy.
    fn services(&self, _paths: &Paths, _config: &Config) -> Vec<Service> {
        Vec::new()
    }
    // Whether overlays may show at all. `overlays` in desktop.json, when
    // set by an administrator, overrides it.
    fn overlays_by_policy(&self) -> bool {
        false
    }
    // Once, after the tray and the main window exist. Keep `host` to emit
    // events from the extension's own sources later.
    fn setup(&self, _app: &AppHandle, _host: &Host) -> Result<(), String> {
        Ok(())
    }
    fn on_event(&self, _app: &AppHandle, _event: &Event) {}
    // The picture (PNG) beside the app name in Windows notifications, such as
    // a role request. None: AIDrive's own icon.
    fn notification_icon(&self) -> Option<&'static [u8]> {
        None
    }
    fn on_signals(&self, _app: &AppHandle, _signals: Signals, _overlays_visible: bool) {}
}

pub struct NoExtension;

impl Extension for NoExtension {}

#[derive(Clone)]
pub struct Host {
    inner: Arc<HostInner>,
}

struct HostInner {
    extension: Arc<dyn Extension>,
    app: AppHandle,
    policy: bool,
    quiet: AtomicBool,
    fullscreen: AtomicBool,
}

impl Host {
    pub(crate) fn new(extension: Arc<dyn Extension>, app: AppHandle, policy: bool) -> Host {
        Host {
            inner: Arc::new(HostInner {
                extension,
                app,
                policy,
                quiet: AtomicBool::new(false),
                fullscreen: AtomicBool::new(false),
            }),
        }
    }

    // Into the feed: the extension hears every event, whoever produced it.
    pub fn emit(&self, event: Event) {
        self.inner.extension.on_event(&self.inner.app, &event);
    }

    pub fn signals(&self) -> Signals {
        Signals {
            fullscreen: self.inner.fullscreen.load(Ordering::SeqCst),
            quiet: self.inner.quiet.load(Ordering::SeqCst),
        }
    }

    pub fn overlays_by_policy(&self) -> bool {
        self.inner.policy
    }

    pub fn overlays_visible(&self) -> bool {
        let s = self.signals();
        self.inner.policy && !s.quiet && !s.fullscreen
    }

    pub(crate) fn set_quiet(&self, quiet: bool) {
        if self.inner.quiet.swap(quiet, Ordering::SeqCst) != quiet {
            self.notify();
        }
    }

    pub(crate) fn set_fullscreen(&self, fullscreen: bool) {
        if self.inner.fullscreen.swap(fullscreen, Ordering::SeqCst) != fullscreen {
            self.notify();
        }
    }

    fn notify(&self) {
        let visible = self.overlays_visible();
        self.inner
            .extension
            .on_signals(&self.inner.app, self.signals(), visible);
    }
}
