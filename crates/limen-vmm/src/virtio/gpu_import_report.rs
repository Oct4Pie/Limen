//! Names the programs on both sides of a buffer share the host cannot make.
//!
//! Venus and the other process-isolated contexts import a shared resource
//! through a host file descriptor. On macOS the classic renderer (`vrend`) has
//! no GBM, so its textures and blobs never export one: the renderer drops the
//! attachment without an error, and the importer later fails with only
//! `invalid res_id`. Attaching an unknown resource fails the same way. The
//! attachment itself still goes ahead; this only makes the failure readable.
use std::collections::BTreeMap;

/// Report the first few failures per importing context, then only at powers
/// of two: a compositor retries a broken buffer on every frame.
const REPORTS_PER_IMPORTER: u32 = 4;

pub(super) enum Source<'a> {
    /// `RESOURCE_CREATE_3D` storage owned by the classic renderer.
    Classic3d,
    /// A blob created by `producer`.
    Blob {
        producer: u32,
        producer_is_classic: bool,
        producer_owner: Option<&'a str>,
    },
    /// The device does not know the resource at all.
    Unknown,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct UnsupportedImport {
    pub(super) resource: u32,
    pub(super) reason: &'static str,
    pub(super) producer_context: Option<u32>,
    pub(super) producer: Option<String>,
    pub(super) importer_context: u32,
    pub(super) importer: Option<String>,
    /// Unsupported attachments into this importer so far, including this one.
    pub(super) count: u32,
}

#[derive(Default)]
pub(super) struct ImportReports {
    /// The classic context that first attached each classic 3D resource. The
    /// kernel attaches a new buffer to its creator before anyone can import it.
    classic_creators: BTreeMap<u32, (u32, Option<String>)>,
    seen: BTreeMap<u32, u32>,
}

impl ImportReports {
    pub(super) fn attached(
        &mut self,
        resource: u32,
        source: &Source<'_>,
        importer: u32,
        importer_is_classic: bool,
        importer_owner: Option<&str>,
    ) -> Option<UnsupportedImport> {
        let (reason, producer_context, producer) = match *source {
            Source::Classic3d if importer_is_classic => {
                self.classic_creators
                    .entry(resource)
                    .or_insert_with(|| (importer, importer_owner.map(str::to_owned)));
                return None;
            }
            Source::Classic3d => {
                let creator = self.classic_creators.get(&resource);
                (
                    "classic-resource-not-exportable",
                    creator.map(|(context, _)| *context),
                    creator.and_then(|(_, owner)| owner.clone()),
                )
            }
            Source::Blob {
                producer_is_classic: false,
                ..
            } => return None,
            Source::Blob { .. } if importer_is_classic => return None,
            Source::Blob {
                producer,
                producer_owner,
                ..
            } => (
                "classic-resource-not-exportable",
                Some(producer),
                producer_owner.map(str::to_owned),
            ),
            Source::Unknown => ("unknown-resource", None, None),
        };
        let count = self.seen.entry(importer).or_default();
        *count = count.saturating_add(1);
        let count = *count;
        (count <= REPORTS_PER_IMPORTER || count.is_power_of_two()).then(|| UnsupportedImport {
            resource,
            reason,
            producer_context,
            producer,
            importer_context: importer,
            importer: importer_owner.map(str::to_owned),
            count,
        })
    }

    pub(super) fn released(&mut self, resource: u32) {
        self.classic_creators.remove(&resource);
    }

    pub(super) fn context_destroyed(&mut self, context: u32) {
        self.seen.remove(&context);
    }

    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_classic_window_buffer_reaching_xwayland_names_its_creator() {
        let mut reports = ImportReports::default();
        // explorer.exe's classic context creates and attaches resource 33.
        assert!(
            reports
                .attached(33, &Source::Classic3d, 12, true, Some("explorer.exe"))
                .is_none()
        );
        // A second classic context does not replace the creator.
        assert!(
            reports
                .attached(33, &Source::Classic3d, 13, true, Some("other"))
                .is_none()
        );
        let report = reports
            .attached(33, &Source::Classic3d, 9, false, Some("Xwayland"))
            .unwrap();
        assert_eq!(report.reason, "classic-resource-not-exportable");
        assert_eq!(report.producer_context, Some(12));
        assert_eq!(report.producer.as_deref(), Some("explorer.exe"));
        assert_eq!(report.importer.as_deref(), Some("Xwayland"));
        reports.released(33);
        let reused = reports
            .attached(33, &Source::Classic3d, 9, false, Some("Xwayland"))
            .unwrap();
        assert_eq!(reused.producer, None);
    }

    #[test]
    fn venus_blobs_and_classic_to_classic_sharing_are_not_reported() {
        let mut reports = ImportReports::default();
        let venus = Source::Blob {
            producer: 20,
            producer_is_classic: false,
            producer_owner: Some("game.exe"),
        };
        assert!(
            reports
                .attached(40, &venus, 4, false, Some("labwc"))
                .is_none()
        );
        let classic = Source::Blob {
            producer: 21,
            producer_is_classic: true,
            producer_owner: Some("glxgears"),
        };
        assert!(reports.attached(41, &classic, 22, true, None).is_none());
        let report = reports
            .attached(41, &classic, 4, false, Some("labwc"))
            .unwrap();
        assert_eq!(report.producer.as_deref(), Some("glxgears"));
        let unknown = reports
            .attached(42, &Source::Unknown, 4, false, Some("labwc"))
            .unwrap();
        assert_eq!(unknown.reason, "unknown-resource");
        assert_eq!(unknown.count, 2);
    }

    #[test]
    fn a_retrying_importer_is_reported_sparsely_until_it_is_recreated() {
        let mut reports = ImportReports::default();
        let counts: Vec<u32> = (0..70)
            .filter_map(|_| reports.attached(7, &Source::Unknown, 4, false, None))
            .map(|report| report.count)
            .collect();
        assert_eq!(counts, [1, 2, 3, 4, 8, 16, 32, 64]);
        reports.context_destroyed(4);
        assert_eq!(
            reports
                .attached(7, &Source::Unknown, 4, false, None)
                .unwrap()
                .count,
            1
        );
        reports.reset();
        assert!(reports.seen.is_empty() && reports.classic_creators.is_empty());
    }
}
