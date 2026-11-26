//! Modal view controller presentation, as `UIViewController` tracks it.
//!
//! Each controller presents at most one other controller, so the presented
//! controllers form a chain that starts at the window's root view controller.
//! Ycode draws none of them and finishes every transition at once.

use std::collections::BTreeMap;

/// The presentation chain: who presents whom.
#[derive(Debug, Default)]
pub struct Presentations {
    /// presenter → the controller it presents.
    presented: BTreeMap<u64, u64>,
    /// presented controller → its presenter.
    presenting: BTreeMap<u64, u64>,
}

/// Why UIKit refused to present a controller.
#[derive(Debug, PartialEq)]
pub enum PresentError {
    /// The presenter already presents `0`. UIKit logs a warning and does nothing.
    AlreadyPresenting(u64),
    /// The presenter is neither the root nor presented. UIKit logs a warning and
    /// does nothing.
    NotInWindowHierarchy,
    /// The controller is already presented, or is the presenter itself. UIKit
    /// raises `NSInvalidArgumentException`.
    AlreadyActive,
}

impl PresentError {
    /// UIKit's message for the refusal.
    pub fn message(&self) -> &'static str {
        match self {
            Self::AlreadyPresenting(_) => {
                "Attempt to present a view controller on a view controller that is already presenting another; UIKit ignores it."
            }
            Self::NotInWindowHierarchy => {
                "Attempt to present a view controller on a view controller whose view is not in the window hierarchy; UIKit ignores it."
            }
            Self::AlreadyActive => {
                "Application tried to present modally a view controller that is already presented or active."
            }
        }
    }
}

impl Presentations {
    /// `presentedViewController`, or 0.
    pub fn presented(&self, controller: u64) -> u64 {
        self.presented.get(&controller).copied().unwrap_or(0)
    }

    /// `presentingViewController`, or 0.
    pub fn presenting(&self, controller: u64) -> u64 {
        self.presenting.get(&controller).copied().unwrap_or(0)
    }

    /// `presentViewController:animated:completion:` sent to `presenter`. `root` is
    /// the window's root view controller, when Ycode knows it.
    pub fn present(
        &mut self,
        presenter: u64,
        controller: u64,
        root: Option<u64>,
    ) -> Result<(), PresentError> {
        if controller == presenter
            || self.presenting.contains_key(&controller)
            || self.presented.contains_key(&controller)
        {
            return Err(PresentError::AlreadyActive);
        }
        if let Some(&current) = self.presented.get(&presenter) {
            return Err(PresentError::AlreadyPresenting(current));
        }
        if root.is_some_and(|root| root != presenter) && !self.presenting.contains_key(&presenter) {
            return Err(PresentError::NotInWindowHierarchy);
        }
        self.presented.insert(presenter, controller);
        self.presenting.insert(controller, presenter);
        Ok(())
    }

    /// `dismissViewControllerAnimated:completion:` sent to `receiver`. A controller
    /// that presents another dismisses that controller and everything above it;
    /// otherwise its presenter dismisses it. Returns the dismissed controllers,
    /// from the top of the chain down, which is empty when there is nothing to
    /// dismiss.
    pub fn dismiss(&mut self, receiver: u64) -> Vec<u64> {
        let base = if self.presented.contains_key(&receiver) {
            receiver
        } else if let Some(&presenter) = self.presenting.get(&receiver) {
            presenter
        } else {
            return Vec::new();
        };
        let mut dismissed = Vec::new();
        let mut current = base;
        while let Some(next) = self.presented.remove(&current) {
            self.presenting.remove(&next);
            dismissed.push(next);
            current = next;
        }
        dismissed.reverse();
        dismissed
    }

    /// Takes `controller` out of the chain, leaving whatever it presents
    /// presented by its presenter, as when the user dismisses an alert that a
    /// picker was presented over. Returns whether it was presented.
    pub fn remove(&mut self, controller: u64) -> bool {
        let Some(presenter) = self.presenting.remove(&controller) else {
            return false;
        };
        self.presented.remove(&presenter);
        if let Some(above) = self.presented.remove(&controller) {
            self.presented.insert(presenter, above);
            self.presenting.insert(above, presenter);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: u64 = 0x10;
    const A: u64 = 0x20;
    const B: u64 = 0x30;
    const C: u64 = 0x40;

    #[test]
    fn presents_a_chain_from_the_root() {
        let mut chain = Presentations::default();
        assert_eq!(chain.present(ROOT, A, Some(ROOT)), Ok(()));
        assert_eq!(chain.present(A, B, Some(ROOT)), Ok(()));
        assert_eq!(chain.presented(ROOT), A);
        assert_eq!(chain.presented(A), B);
        assert_eq!(chain.presented(B), 0);
        assert_eq!(chain.presenting(B), A);
        assert_eq!(chain.presenting(A), ROOT);
        assert_eq!(chain.presenting(ROOT), 0);
    }

    #[test]
    fn refuses_presentations_uikit_refuses() {
        let mut chain = Presentations::default();
        chain.present(ROOT, A, Some(ROOT)).unwrap();
        assert_eq!(
            chain.present(ROOT, C, Some(ROOT)),
            Err(PresentError::AlreadyPresenting(A))
        );
        assert_eq!(
            chain.present(C, B, Some(ROOT)),
            Err(PresentError::NotInWindowHierarchy)
        );
        assert_eq!(
            chain.present(A, A, Some(ROOT)),
            Err(PresentError::AlreadyActive)
        );
        assert_eq!(
            chain.present(A, ROOT, Some(ROOT)),
            Err(PresentError::AlreadyActive)
        );
        assert_eq!(chain.presenting(C), 0);
        // Without a known root any presenter is accepted.
        assert_eq!(chain.present(C, B, None), Ok(()));
    }

    #[test]
    fn dismisses_from_the_presenter_or_the_presented_controller() {
        let mut chain = Presentations::default();
        chain.present(ROOT, A, Some(ROOT)).unwrap();
        chain.present(A, B, Some(ROOT)).unwrap();
        // A presents B, so A dismisses B.
        assert_eq!(chain.dismiss(A), [B]);
        assert_eq!(chain.presented(A), 0);
        assert_eq!(chain.presenting(B), 0);
        assert_eq!(chain.presented(ROOT), A);
        // B presents nothing, so its presenter dismisses it.
        chain.present(A, B, Some(ROOT)).unwrap();
        assert_eq!(chain.dismiss(B), [B]);
        assert_eq!(chain.presented(A), 0);
        // The root dismisses the whole chain.
        chain.present(A, B, Some(ROOT)).unwrap();
        assert_eq!(chain.dismiss(ROOT), [B, A]);
        assert_eq!(chain.presented(ROOT), 0);
        assert_eq!(chain.presenting(A), 0);
        assert!(chain.dismiss(ROOT).is_empty());
        assert!(chain.dismiss(C).is_empty());
    }

    #[test]
    fn removes_a_controller_from_the_middle_of_the_chain() {
        let mut chain = Presentations::default();
        chain.present(ROOT, A, Some(ROOT)).unwrap();
        chain.present(A, B, Some(ROOT)).unwrap();
        assert!(chain.remove(A));
        assert_eq!(chain.presented(ROOT), B);
        assert_eq!(chain.presenting(B), ROOT);
        assert_eq!(chain.presenting(A), 0);
        assert_eq!(chain.presented(A), 0);
        assert!(!chain.remove(A));
        assert!(chain.remove(B));
        assert_eq!(chain.presented(ROOT), 0);
    }
}
