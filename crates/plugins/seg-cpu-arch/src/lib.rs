//! `cpu_arch` prompt segment: the CPU architecture the shell runs on
//! (`x86_64`, `aarch64`...).

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use hzksh_seg_common::hzksh_api::{PluginError, PromptCtx, Segment, SegmentOut, Side};

pub struct CpuArch;

impl Segment for CpuArch {
    fn name(&self) -> &'static str {
        "cpu_arch"
    }
    fn side(&self) -> Side {
        Side::Right
    }
    fn applies(&self, _: &PromptCtx<'_>) -> bool {
        true
    }
    fn render(&self, _: &PromptCtx<'_>) -> Result<Option<SegmentOut>, PluginError> {
        Ok(Some(SegmentOut::new(std::env::consts::ARCH, 172)))
    }
}

hzksh_seg_common::segment_plugin!("cpu_arch", CpuArch);

#[cfg(test)]
mod tests {
    use hzksh_seg_common::testing::render;

    use super::*;

    #[test]
    fn names_the_architecture() {
        assert_eq!(
            render(&CpuArch, &[]).as_deref(),
            Some(std::env::consts::ARCH)
        );
    }
}
