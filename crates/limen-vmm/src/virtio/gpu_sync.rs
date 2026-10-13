use anyhow::Result;

use crate::virgl::{RendererFence, RendererFenceStatus, VirglRenderer};

/// Why a renderer fence exists determines how it may retire.
///
/// Both policies retire by polling from the coordinator. They differ in what
/// becomes legal after completion: a guest response may enter the used ring,
/// while a presentation-readiness fence permits sampling the producer texture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FenceRetirementPolicy {
    DeferredGuestResponse,
    PresentationReadiness,
}

pub(super) struct FenceRetirement {
    fence: RendererFence,
    policy: FenceRetirementPolicy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FenceRetirementStatus {
    /// Producer work is incomplete. Keep the previous known-good frame and
    /// leave the new guest response pending.
    Pending,
    /// Producer work is complete. The new surface may now replace the
    /// previous known-good frame.
    Complete,
    /// Synchronization failed to establish completion. Keep the previous
    /// known-good frame and fail the new guest operation.
    TimedOut,
}

impl FenceRetirementStatus {
    pub(super) const fn permits_new_presentation(self) -> bool {
        matches!(self, Self::Complete)
    }
}

impl FenceRetirement {
    pub(super) const fn new(fence: RendererFence, policy: FenceRetirementPolicy) -> Self {
        Self { fence, policy }
    }

    pub(super) fn poll(&self, renderer: &VirglRenderer) -> Result<FenceRetirementStatus> {
        match renderer.poll_fence(self.fence)? {
            RendererFenceStatus::Pending => Ok(FenceRetirementStatus::Pending),
            RendererFenceStatus::Complete => Ok(FenceRetirementStatus::Complete),
            RendererFenceStatus::TimedOut => Ok(FenceRetirementStatus::TimedOut),
        }
    }

    pub(super) const fn policy(&self) -> FenceRetirementPolicy {
        self.policy
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retirement_policies_are_distinct_contracts() {
        assert_ne!(
            FenceRetirementPolicy::DeferredGuestResponse,
            FenceRetirementPolicy::PresentationReadiness
        );
    }

    #[test]
    fn only_completed_producer_work_can_replace_the_known_good_frame() {
        assert!(!FenceRetirementStatus::Pending.permits_new_presentation());
        assert!(FenceRetirementStatus::Complete.permits_new_presentation());
        assert!(!FenceRetirementStatus::TimedOut.permits_new_presentation());
    }
}
