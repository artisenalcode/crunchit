use crate::output;
use anyhow::Result;
use std::fs;
use std::path::Path;

/// Minifies with oxvg's default jobs. By default `<metadata>` (licence, author RDF)
/// and `<desc>` (accessible description) stay; `--strip-metadata` removes them too.
pub(crate) fn optimize(path: &Path, _lossy: bool, strip: bool) -> Result<u64> {
    let initial_size = fs::metadata(path)?.len();
    let content = fs::read_to_string(path)?;

    use oxvg_ast::{parse::roxmltree::parse, serialize::Node as _, visitor::Info};
    use oxvg_optimiser::Jobs;

    let optimized_content = parse(&content, |dom, allocator| {
        let mut jobs = Jobs::default();
        if !strip {
            jobs.remove_metadata = None;
            jobs.remove_desc = None;
        }
        jobs.run(dom, &Info::new(allocator))
            .map_err(|e| anyhow::anyhow!("svg optimise error: {e:?}"))?;
        dom.serialize()
            .map_err(|e| anyhow::anyhow!("svg serialise error: {e:?}"))
    })
    .map_err(|e| anyhow::anyhow!("svg parse error: {}", e))??;

    if (optimized_content.len() as u64) < initial_size {
        output::replace(path, optimized_content.as_bytes())?;
        Ok(initial_size - optimized_content.len() as u64)
    } else {
        Ok(0)
    }
}
