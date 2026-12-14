// The name the app shell shows: the Tauri config's `productName`, so an app
// that embeds this crate under its own name shows that name in the tray, the
// menus, window titles and messages. "AIDrive" when none is set. Names of the
// bundled stack itself ("the AIDrive API", importing an existing AIDrive)
// stay as they are: they describe what runs, whatever the shell is called.
use std::sync::OnceLock;

pub const DEFAULT: &str = "AIDrive";

static NAME: OnceLock<String> = OnceLock::new();

fn clean(product_name: Option<&str>) -> String {
    product_name
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or(DEFAULT)
        .to_owned()
}

/// Set once at startup; later calls are ignored.
pub fn set(product_name: Option<&str>) {
    let _ = NAME.set(clean(product_name));
}

pub fn name() -> &'static str {
    NAME.get().map(String::as_str).unwrap_or(DEFAULT)
}

/// The tray and window texts for one product name.
#[derive(Debug, PartialEq)]
pub struct Labels {
    pub starting: String,
    pub open: String,
    pub quit: String,
    pub stopping: String,
    pub running: String,
    pub window_title: String,
}

impl Labels {
    pub fn for_product(name: &str) -> Labels {
        Labels {
            starting: format!("Starting {name}"),
            open: format!("Open {name}"),
            quit: format!("Quit {name}"),
            stopping: format!("Stopping {name}"),
            running: format!("{name} is running"),
            window_title: name.to_owned(),
        }
    }

    pub fn current() -> Labels {
        Labels::for_product(name())
    }

    /// Tooltip text: the name, then what is going on.
    pub fn tooltip(&self, summary: &str) -> String {
        format!("{}: {summary}", self.window_title)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_product_name_is_shown_everywhere() {
        let l = Labels::for_product("Northwind Notes");
        assert_eq!(l.open, "Open Northwind Notes");
        assert_eq!(l.quit, "Quit Northwind Notes");
        assert_eq!(l.starting, "Starting Northwind Notes");
        assert_eq!(l.stopping, "Stopping Northwind Notes");
        assert_eq!(l.running, "Northwind Notes is running");
        assert_eq!(l.window_title, "Northwind Notes");
        assert_eq!(l.tooltip("stopping"), "Northwind Notes: stopping");
        assert!(
            [&l.open, &l.quit, &l.starting, &l.stopping, &l.running]
                .iter()
                .all(|s| !s.contains(DEFAULT)),
            "no label keeps the default name"
        );
    }

    #[test]
    fn the_default_is_aidrive() {
        assert_eq!(clean(None), "AIDrive");
        assert_eq!(clean(Some("   ")), "AIDrive");
        assert_eq!(clean(Some(" Northwind Notes ")), "Northwind Notes");
        assert_eq!(Labels::for_product(DEFAULT).open, "Open AIDrive");
    }
}
