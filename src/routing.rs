use crate::poi::{Value, fields};
use anyhow::Result;

/// Count the encoded blocks in the routing section, excluding the separate HH index.
pub fn count_blocks(section: &[u8]) -> Result<usize> {
    fields(section).try_fold(0, |count, field| {
        Ok(count + usize::from(matches!(field?, (15, Value::Bytes(_)))))
    })
}
