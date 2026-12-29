//! What a check found.

use pdfc_core::ObjectId;

use crate::rules::{Rule, Standard};

/// Most places kept for one rule; the count goes on.
pub const FINDING_PLACES_MAX: usize = 16;
/// Most different notes on what was not checked.
const SKIPPED_MAX: usize = 256;

/// Where something was found. Both are `None` for the document itself.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Place {
    /// The page, counted from 1.
    pub page: Option<u32>,
    /// The structure element, font, annotation or other object.
    pub object: Option<ObjectId>,
}

/// A rule the document breaks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    /// The rule.
    pub rule: Rule,
    /// How often it is broken.
    pub count: u32,
    /// The first [`FINDING_PLACES_MAX`] places.
    pub places: Vec<Place>,
}

/// A part of the document that could not be checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skipped {
    /// What was not checked, and why.
    pub reason: String,
    /// How often.
    pub count: u32,
    /// The first place.
    pub place: Place,
}

/// The result of a check.
///
/// Software can decide only some of the requirements. A report without
/// findings means that none of the checked rules is broken; whether the
/// document is accessible also depends on [`HUMAN_CHECKS`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    /// The part of PDF/UA the document was held against.
    pub standard: Standard,
    /// The broken rules, in the order of [`Rule::ALL`].
    pub findings: Vec<Finding>,
    /// What could not be checked.
    pub skipped: Vec<Skipped>,
}

impl Report {
    pub(crate) fn new(standard: Standard) -> Self {
        Self {
            standard,
            findings: Vec::new(),
            skipped: Vec::new(),
        }
    }

    /// `true` when everything that software can check was checked and no
    /// rule is broken. It does not mean that a person has looked at the
    /// document.
    #[must_use]
    pub fn passed(&self) -> bool {
        self.findings.is_empty() && self.skipped.is_empty()
    }

    /// The finding for `rule`, if the document breaks it.
    #[must_use]
    pub fn finding(&self, rule: Rule) -> Option<&Finding> {
        self.findings.iter().find(|finding| finding.rule == rule)
    }

    /// Adds a finding. Rules the standard does not have are ignored, so
    /// callers need not ask.
    pub(crate) fn add(&mut self, rule: Rule, place: Place) {
        if rule.code(self.standard).is_none() {
            return;
        }
        let at = self.findings.partition_point(|finding| finding.rule < rule);
        match self.findings.get_mut(at) {
            Some(finding) if finding.rule == rule => {
                finding.count = finding.count.saturating_add(1);
                if finding.places.len() < FINDING_PLACES_MAX {
                    finding.places.push(place);
                }
            }
            _ => self.findings.insert(
                at,
                Finding {
                    rule,
                    count: 1,
                    places: vec![place],
                },
            ),
        }
    }

    pub(crate) fn skip(&mut self, reason: impl Into<String>, place: Place) {
        let reason = reason.into();
        if let Some(known) = self.skipped.iter_mut().find(|known| known.reason == reason) {
            known.count = known.count.saturating_add(1);
        } else if self.skipped.len() < SKIPPED_MAX {
            self.skipped.push(Skipped {
                reason,
                count: 1,
                place,
            });
        }
    }
}

/// What only a person can decide, whatever a report says.
pub const HUMAN_CHECKS: &[&str] = &[
    "The tags follow the order in which the page is meant to be read.",
    "Each part has the tag that fits what it is: headings, lists, tables, quotes and notes.",
    "Everything that carries meaning is tagged, and only decoration is marked as an artifact.",
    "Descriptions of figures, formulas, links and form fields say what a reader needs to know.",
    "Nothing is told by color, contrast, sound or position alone, and nothing flickers.",
    "The languages named are the languages used, and the title describes the document.",
    "Header cells announce the right rows and columns.",
    "Text made by character recognition is correct.",
    "Scripts and actions work without a mouse, and no time limit cuts a reader off.",
];
