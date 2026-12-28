//! Apply project exclusions equally to files sent to and returned from a worker.
use anyhow::Result;
use globset::{Glob, GlobSet, GlobSetBuilder};

pub(crate) fn patterns(list: &[String]) -> Result<GlobSet> {
    let mut builder = GlobSetBuilder::new();
    for s in list {
        let pat = s.trim_end_matches('/');
        if pat.is_empty() {
            continue;
        }
        let clean = pat.trim_start_matches('/');
        builder.add(Glob::new(clean)?);
        if !pat.starts_with('/') {
            builder.add(Glob::new(&format!("**/{clean}"))?);
        }
    }
    Ok(builder.build()?)
}
