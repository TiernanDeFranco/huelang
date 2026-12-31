pub mod adt_layout;
mod blob_cache;
#[doc(hidden)]
pub mod cache_codec;
#[doc(hidden)]
pub mod cache_limits;
mod call_graph;
pub mod compiler_events;
pub mod diag;
pub mod ffi;
mod generics;
pub mod huedoc;
pub mod huelib;
#[doc(hidden)]
pub mod installation;
pub mod ir;
mod layout;
pub mod native;
pub mod reflection;
pub mod resolve;
pub mod sema;
mod session;
mod shader;
pub use shader::{indexed_compaction_artifact, shader_artifact, shader_artifact_reachable_draw, dxil_artifact, dxil_module, dxil_artifact_reachable_draw, dxil_module_reachable_draw, metal_artifact, metal_bindless_artifact, metal_artifact_reachable_draw, ShaderBackend};
mod summaries;
pub mod syntax;
pub mod target;
pub mod verify;
pub use session::{
    CacheInventory, CacheStats, Check, DEFAULT_PROOF_CACHE_BYTES, DataStackRegion,
    PersistentCacheStats, ProofCacheInventory, Session, Settings, Timings, inspect_proof_cache,
    prune_proof_cache,
};
pub use summaries::{FunctionSummary, VerificationStatus};
mod inference;
mod macros;
mod traits;
