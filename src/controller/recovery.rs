use super::*;

/// Called only while holding the exclusive controller endpoint.
pub(super) fn restore_saved() -> Result<()> {
    if let Some(j) = journal()? {
        bridge::restore(&Windows, &j.session)?;
        settings::clear(SESSION)?;
    }
    Ok(())
}
