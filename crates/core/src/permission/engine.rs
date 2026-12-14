//! PermissionEngine implementation (owned by T1.C2).
//!
//! Phase 0 freezes only the contract types in `permission.rs`. T1.C2 adds the
//! concrete `PermissionEngine` here: globset rule evaluation, global-deny
//! precedence, a single FIFO `Ask` prompt queue, `PermissionRequested` /
//! `PermissionResolved` events, cancellation and `AllowAlways` persistence.
