//! The recording control window and the dashed frame around the region,
//! then the hand-off to the viewer. OWNER: UI agent.

use anyhow::Result;

use super::RecordTarget;
use crate::config::Config;

pub fn run(target: RecordTarget, config: Config) -> Result<()> {
    let _ = (target, config);
    anyhow::bail!("screen recording is only available on macOS for now")
}
