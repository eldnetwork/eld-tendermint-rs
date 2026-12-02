//! Restore stub. The start-mode choice lives in `node`.
//!
//! This wipes chain data, puts the previous privval height back, and returns
//! an error. Summary fetch and state install are not implemented.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::Path;

use eld_tendermint_config::load_home;
use eld_tendermint_types::{Level, log_line};

use crate::error::{Error, fail};

/// Wipe residual chain data and stop.
///
/// Uses `unsafe-reset-all` with the address book kept. The privval state file
/// from before the wipe is written back, so a later start still has the old
/// height. Summary fetch and state install do not exist yet, so this always
/// returns an error after a successful wipe.
pub(crate) fn prepare_restore(home: &Path) -> Error {
    log_line(Level::Info, "main", "restore path entered", &[]);
    let config = match load_home(home) {
        Ok(config) => config,
        Err(err) => return fail(err),
    };
    let state_path = config.priv_validator_state_file();
    let saved_state = match read_if_file(&state_path) {
        Ok(bytes) => bytes,
        Err(err) => return err,
    };
    if let Err(err) = crate::reset::unsafe_reset_all(home, true) {
        return err;
    }
    if let Some(bytes) = saved_state {
        if let Err(err) = write_privval_state(&state_path, &bytes) {
            return err;
        }
    }
    Error::new("restore stopped after wipe: summary fetch and state install are not implemented")
}

fn read_if_file(path: &Path) -> Result<Option<Vec<u8>>, Error> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(Error::new(format!(
            "failed to read {}: {err}",
            path.display()
        ))),
    }
}

fn write_privval_state(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    else {
        return Err(Error::new(format!(
            "priv validator state has no directory: {}",
            path.display()
        )));
    };
    let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
        return Err(Error::new(format!(
            "priv validator state has no file name: {}",
            path.display()
        )));
    };
    fs::create_dir_all(parent).map_err(fail)?;
    let tmp_path = parent.join(format!(".{file_name}.tmp"));
    let io_err = |err: io::Error| Error::new(format!("failed to write {}: {err}", path.display()));
    {
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp_path).map_err(io_err)?;
        file.write_all(bytes).map_err(io_err)?;
        file.sync_all().map_err(io_err)?;
    }
    fs::rename(&tmp_path, path).map_err(io_err)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex, MutexGuard};
    use std::time::{SystemTime, UNIX_EPOCH};

    use eld_tendermint_privval::FilePV;
    use eld_tendermint_types::set_log_capture;

    use super::prepare_restore;

    fn lock() -> MutexGuard<'static, ()> {
        crate::node::LOG_TEST_LOCK
            .lock()
            .unwrap_or_else(|err| err.into_inner())
    }

    struct Capture(Arc<Mutex<String>>);

    impl Capture {
        fn start() -> Self {
            let buf = Arc::new(Mutex::new(String::new()));
            set_log_capture(Some(Arc::clone(&buf)));
            Self(buf)
        }

        fn text(&self) -> String {
            self.0.lock().unwrap().clone()
        }
    }

    impl Drop for Capture {
        fn drop(&mut self) {
            set_log_capture(None);
        }
    }

    struct TempHome(PathBuf);

    impl TempHome {
        fn new(name: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!("eld-tm-restore-{nanos}-{name}"));
            fs::create_dir_all(path.join("config")).unwrap();
            fs::create_dir_all(path.join("data")).unwrap();
            fs::write(
                path.join("config/config.toml"),
                b"moniker = \"restore-stub\"\n",
            )
            .unwrap();
            Self(path)
        }
    }

    impl Drop for TempHome {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn prepare_restore_wipes_chain_data_and_keeps_privval_height() {
        let _guard = lock();
        let home = TempHome::new("wipe");
        let mut pv = FilePV::load_or_gen_file_pv(
            home.0.join("config/priv_validator_key.json"),
            home.0.join("data/priv_validator_state.json"),
        )
        .unwrap();
        pv.last_sign_state.height = 15;
        pv.last_sign_state.round = 2;
        pv.last_sign_state.step = 3;
        pv.save_state().unwrap();
        let blockstore = home.0.join("data/blockstore");
        fs::create_dir_all(&blockstore).unwrap();
        fs::write(blockstore.join("IDENTITY"), b"rocks").unwrap();
        fs::write(home.0.join("data/cs.wal"), b"wal").unwrap();
        fs::write(home.0.join("config/addrbook.json"), b"{\"key\":\"keep\"}\n").unwrap();
        let genesis = home.0.join("config/genesis.json");
        fs::write(&genesis, b"{}\n").unwrap();

        let buf = Capture::start();
        let err = prepare_restore(&home.0);
        assert!(
            buf.text().contains("restore path entered"),
            "{}",
            buf.text()
        );
        assert_eq!(
            err.to_string(),
            "restore stopped after wipe: summary fetch and state install are not implemented"
        );
        assert!(!blockstore.exists());
        assert!(!home.0.join("data/cs.wal").exists());
        assert_eq!(
            fs::read(home.0.join("config/addrbook.json")).unwrap(),
            b"{\"key\":\"keep\"}\n"
        );
        assert_eq!(fs::read(&genesis).unwrap(), b"{}\n");
        let pv = FilePV::load(
            home.0.join("config/priv_validator_key.json"),
            home.0.join("data/priv_validator_state.json"),
        )
        .unwrap();
        assert_eq!(pv.last_sign_state.height, 15);
        assert_eq!(pv.last_sign_state.round, 2);
        assert_eq!(pv.last_sign_state.step, 3);
    }
}
