//! The build's networks (`docs/privileged-helper.md` section 9.5): the
//! fetch namespace, its table and resolvers, the cut, and a ticked node's
//! own namespace.

pub mod netlink;
pub mod netns;
pub mod pasta;
pub mod resolv;
pub mod table;
pub mod token;
pub mod userns;
