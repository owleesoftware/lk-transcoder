//! "Get a code in Lightkeeper": the web client opened in the person's
//! browser where a transcoder is added. The address is the product's public
//! site, a constant here: the page names none, so the command can open
//! nothing else.

use crate::licences::Opener;

/// Where the web client opens its "Add transcoder" form.
pub const ADD_TRANSCODER: &str = "https://app.lkpr.site/queue?add=transcoder";

/// Opens `ADD_TRANSCODER` in the browser; the error is the word `browser`.
pub fn open_lightkeeper(opener: &dyn Opener) -> Result<(), String> {
    opener
        .open_address(ADD_TRANSCODER)
        .map_err(|_| "browser".to_string())
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Mutex;

    use super::open_lightkeeper;
    use crate::licences::Opener;

    /// Records the addresses it is asked to open, and answers `fails`.
    #[derive(Default)]
    struct Fake {
        opened: Mutex<Vec<String>>,
        fails: bool,
    }

    impl Opener for Fake {
        fn open_folder(&self, _dir: &Path) -> std::io::Result<()> {
            unreachable!("Lightkeeper is no folder")
        }

        fn open_address(&self, address: &str) -> std::io::Result<()> {
            self.opened.lock().unwrap().push(address.to_owned());
            if self.fails {
                Err(std::io::Error::other("no browser"))
            } else {
                Ok(())
            }
        }
    }

    #[test]
    fn the_add_transcoder_form_is_opened() {
        let fake = Fake::default();
        assert_eq!(open_lightkeeper(&fake), Ok(()));
        assert_eq!(
            *fake.opened.lock().unwrap(),
            vec!["https://app.lkpr.site/queue?add=transcoder".to_string()]
        );
    }

    #[test]
    fn a_browser_that_cannot_be_opened_is_an_error() {
        let fake = Fake {
            fails: true,
            ..Fake::default()
        };
        assert_eq!(open_lightkeeper(&fake), Err("browser".to_string()));
    }
}
