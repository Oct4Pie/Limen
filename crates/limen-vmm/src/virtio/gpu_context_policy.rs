//! Display ownership comes from the launcher, never from the currently scanned
//! buffer: direct scan-out can display a game-owned buffer on a healthy desktop.
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct ContextPolicy {
    desktop_names: BTreeSet<Vec<u8>>,
    desktop_contexts: BTreeSet<u32>,
}

impl ContextPolicy {
    pub(super) fn new(names: &str) -> Self {
        Self {
            desktop_names: names
                .split(',')
                .filter(|name| !name.is_empty())
                .map(|name| name.as_bytes().to_vec())
                .collect(),
            ..Self::default()
        }
    }

    pub(super) fn created(&mut self, id: u32, name: &[u8]) {
        self.destroyed(id);
        let name = name.strip_suffix(&[0]).unwrap_or(name);
        let name = if name.starts_with(b"limen-lane=") {
            name.splitn(2, |byte| *byte == b':').nth(1).unwrap_or(&[])
        } else {
            name
        };
        if self.desktop_names.contains(name) {
            self.desktop_contexts.insert(id);
        }
    }

    pub(super) fn destroyed(&mut self, id: u32) {
        self.desktop_contexts.remove(&id);
    }

    pub(super) fn lost_desktop(&self, id: u32) -> bool {
        self.desktop_contexts.contains(&id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fullscreen_game_buffer_does_not_make_its_context_the_desktop() {
        let mut policy = ContextPolicy::new("labwc");
        policy.created(4, b"labwc");
        policy.created(24, b"GTAIV.exe");
        policy.created(25, b"Xwayland");
        assert!(policy.lost_desktop(4));
        assert!(!policy.lost_desktop(24));
        assert!(!policy.lost_desktop(25));
        policy.created(5, b"limen-lane=kosmickrisp:labwc");
        policy.created(26, b"limen-lane=kosmickrisp:GTAIV.exe");
        assert!(policy.lost_desktop(5));
        assert!(!policy.lost_desktop(26));
        policy.created(27, b"limen-lane=labwc");
        assert!(!policy.lost_desktop(27));
    }

    #[test]
    fn xorg_and_reused_context_ids_follow_the_launchers_role() {
        let mut policy = ContextPolicy::new("Xorg");
        policy.created(1, b"Xorg\0");
        assert!(policy.lost_desktop(1));
        policy.destroyed(1);
        policy.created(1, b"OpenGL game");
        assert!(!policy.lost_desktop(1));
        policy.created(1, b"Xorg");
        assert!(policy.lost_desktop(1));
    }
}
