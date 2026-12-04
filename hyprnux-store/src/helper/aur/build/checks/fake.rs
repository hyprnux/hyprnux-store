//! Checks for the steps' tests: each answers what was scripted, in order,
//! else refuses (never the system's checker).

use std::collections::{BTreeMap, VecDeque};
use std::os::fd::BorrowedFd;

use super::Checks;
use crate::aurcheck::answer::PackageAnswer;
use crate::helper::aur::build::verb::shared::Announced;
use crate::helper::aur::build::Stop;
use crate::helper::aur::protocol::NodeIndex;
use crate::ident::PackageFileName;

#[allow(
    dead_code,
    reason = "the build's contract: used by its step's file in the parallel slices"
)]
#[derive(Debug, Default)]
pub struct FakeChecks {
    /// The `srcinfo` answers, in order.
    pub srcinfo: VecDeque<Result<Announced, Stop>>,
    /// The `package` answers, by file name.
    pub packages: BTreeMap<String, Result<PackageAnswer, Stop>>,
    /// Every `srcinfo` input, in order.
    pub read: Vec<Vec<u8>>,
}

impl Checks for FakeChecks {
    fn srcinfo(&mut self, _: NodeIndex, bytes: &[u8]) -> Result<Announced, Stop> {
        self.read.push(bytes.to_vec());
        self.srcinfo
            .pop_front()
            .unwrap_or_else(|| Err(Stop::Internal("fake checks: srcinfo not scripted".into())))
    }

    fn package(
        &mut self,
        _: NodeIndex,
        _: BorrowedFd<'_>,
        file: &PackageFileName,
    ) -> Result<PackageAnswer, Stop> {
        self.packages
            .get(file.as_str())
            .cloned()
            .unwrap_or_else(|| Err(Stop::Internal(format!("fake checks: {file} not scripted"))))
    }
}
