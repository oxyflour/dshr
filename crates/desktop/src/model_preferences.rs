use std::{fs, io, io::Write, path::Path};

use dshr_agent_core::SessionModel;
use tempfile::NamedTempFile;

const FILE: &str = "default-model.json";

pub(super) fn load(home: &Path) -> io::Result<SessionModel> {
    let bytes = match fs::read(home.join(FILE)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(SessionModel::native_default());
        }
        Err(error) => return Err(error),
    };
    serde_json::from_slice::<SessionModel>(&bytes)?.checked()
}

pub(super) fn remember(home: &Path, selected: &SessionModel) -> io::Result<bool> {
    if load(home).is_ok_and(|current| current == *selected) {
        return Ok(false);
    }
    fs::create_dir_all(home)?;
    let mut staged = NamedTempFile::new_in(home)?;
    serde_json::to_writer(&mut staged, selected)?;
    writeln!(staged)?;
    staged.as_file().sync_all()?;
    staged
        .persist(home.join(FILE))
        .map_err(|error| error.error)?;
    Ok(true)
}
