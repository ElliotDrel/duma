//! Only the rotating refresh token persists between launches.
use crate::paths::Channel;
use crate::replay;
use keyring::{Entry, Error};

fn entry() -> Result<Entry, Error> {
    Entry::new(Channel::current().display_name(), "supabase-refresh-token")
}

pub(crate) fn load() -> Result<Option<String>, Error> {
    if replay::get().is_some() {
        return Ok(Some("replay".into()));
    }
    match entry()?.get_password() {
        Err(Error::NoEntry) => Ok(None),
        result => result.map(Some),
    }
}

pub(crate) fn save(token: Option<&str>) -> Result<(), Error> {
    if replay::get().is_some() {
        return Ok(());
    }
    let entry = entry()?;
    match token {
        Some(token) => entry.set_password(token),
        None => match entry.delete_credential() {
            Err(Error::NoEntry) => Ok(()),
            result => result,
        },
    }
}
