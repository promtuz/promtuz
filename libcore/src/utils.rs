/// A storage error is worth retrying; every other failure of an authenticated payload is final.
pub fn is_storage_error(e: &anyhow::Error) -> bool {
    e.chain().any(|c| c.is::<rusqlite::Error>())
}
