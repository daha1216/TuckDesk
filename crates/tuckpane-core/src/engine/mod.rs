//! Pure business logic engines: search, sort, auto-organize, desktop update matching,
//! drop validation, nested organizer containment, and expansion rules.

pub mod auto_organize;
pub mod containment;
pub mod drop_validator;
pub mod search;
pub mod sort;
pub mod update_match;
pub use auto_organize::{
    AutoOrganizeCandidate, AutoOrganizePlannedMove, AutoOrganizeRules, AutoOrganizeTarget,
    AutoOrganizeUndoBatch, AutoOrganizeUndoEntry,
};
pub use containment::{
    ITEM_PREFIX as ORGANIZER_ITEM_PREFIX, OrganizerContainment, OrganizerContainmentFailure,
    OrganizerContainmentMoveResult, OrganizerContainmentSnapshot, OrganizerKinds,
    can_enable_permanent, is_permanent, item_key as organizer_item_key, normalize_expansion_mode,
    try_parse_item_key as try_parse_organizer_item_key,
};
pub use drop_validator::{DropOperation, DropValidationResult, DropValidator};
pub use search::{OrganizerSearch, OrganizerSearchEntry, OrganizerSearchHit, SearchIndex};
pub use sort::{OrganizerSortOrder, SortableItemMetadata, natural_cmp_logical};
pub use update_match::{
    DesktopItemSnapshot, DesktopUpdateMatch, DesktopUpdateMatchKind, DesktopUpdateMatchRules,
    OrganizerItemSnapshot, normalize_match_path,
};
