use super::{CheckCtx, InvariantBrand};

/// Private-field withholding token bound at compile time to the [`CheckCtx`] that issued it.
/// Checks cannot construct `Withheld` without going through `CheckCtx::issue_withheld`, which
/// records its coverage note (subject to `Acc::note`'s `limits.notes` budget) and marks that
/// context's run incomplete.
#[must_use]
pub struct Withheld<'scope>(InvariantBrand<'scope>);

impl<'scope, 'pkg> CheckCtx<'scope, 'pkg> {
    /// Internal choke point: the ONLY constructor of [`Withheld`] in the entire crate.
    /// Records the coverage note in `acc` (subject to inherited `Acc::note` budget limits: at
    /// `limits.notes == 0`, no coverage notes are retained; exhausting a positive cap replaces the
    /// last slot with the deterministic truncation marker) and marks this context's run incomplete
    /// before returning a branded [`Withheld`].
    pub(super) fn issue_withheld(&mut self, message: String, deduplicate: bool) -> Withheld<'scope> {
        if !deduplicate || !self.acc.has_coverage_note(&message) {
            self.acc.note(message);
        }
        self.acc.set_incomplete();
        Withheld(self._brand)
    }
}
