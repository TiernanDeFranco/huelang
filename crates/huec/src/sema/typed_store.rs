//! A batch is one module's pre-staging bodies, never a verification report.
//! The current resolver and signature pass always run. Restored candidates
//! pass the same dependency checks as in-process bodies before reuse.
use super::*;
use crate::blob_cache::Store;
use bincode::Options;
use std::{
    hash::{Hash, Hasher},
    io::{self, Write},
    path::Path,
};

const MIN_FUNCTIONS: usize = 128;
const MIN_CALLS: usize = 2048;
const MAX_BYTES: usize = 8 * 1024 * 1024;

// Re-lowering simple arithmetic is cheaper than decoding its IR. Estimate
// the cost of repeated call resolution without recursively walking the AST.
// Under-counting nested calls only forgoes reuse.
fn worthwhile(project: &Project, ids: &[usize]) -> bool {
    if ids.len() < MIN_FUNCTIONS {
        return false;
    }
    ids.iter()
        .flat_map(|&id| &project.functions[id].function.body.stmts)
        .filter(|stmt| {
            let value = match &stmt.kind {
                S::Let {
                    init: Some(value), ..
                }
                | S::LetDestructure { init: value, .. }
                | S::Expr(value)
                | S::Return(Some(value)) => value,
                _ => return false,
            };
            matches!(value.kind, E::Call(..) | E::Method(..))
        })
        .nth(MIN_CALLS - 1)
        .is_some()
}

#[derive(serde::Deserialize)]
struct Body {
    id: usize,
    locals: Vec<ir::Local>,
    blocks: Vec<ir::Block>,
    iteration_bound: Option<Box<ir::IterationBound>>,
    dependencies: BodyDependencies,
}

struct Output {
    key: String,
    bytes: Vec<u8>,
}

pub(super) struct Batch {
    store: Store,
    incoming: HashMap<usize, Body>,
    outgoing: Vec<Output>,
    destinations: HashMap<usize, usize>,
}

impl Batch {
    pub(super) fn open(root: &Path, project: &Project, signatures: &[Signature]) -> Option<Self> {
        if project.functions.len() < MIN_FUNCTIONS {
            return None;
        }
        let mut modules = BTreeMap::<usize, Vec<usize>>::new();
        for (id, entry) in project.functions.iter().enumerate() {
            modules.entry(entry.module).or_default().push(id);
        }
        modules.retain(|_, ids| worthwhile(project, ids));
        if modules.is_empty() {
            return None;
        }
        let store = Store::open(root, "typed-v1", "ir").ok()?;
        let mut batch = Self {
            store,
            incoming: HashMap::new(),
            outgoing: Vec::new(),
            destinations: HashMap::new(),
        };
        for (module, ids) in modules {
            let Some(key) = key(project, signatures, module, &ids) else {
                continue;
            };
            if let Some(bytes) = batch.store.restore(&key)
                && let Some(bodies) = decode(&bytes, &ids)
            {
                batch.incoming.extend(bodies);
            } else {
                let index = batch.outgoing.len();
                batch
                    .destinations
                    .extend(ids.into_iter().map(|id| (id, index)));
                batch.outgoing.push(Output {
                    key,
                    bytes: Vec::new(),
                });
            }
        }
        Some(batch)
    }

    pub(super) fn take(
        &mut self,
        id: usize,
        signature: &Signature,
        trait_contract: Option<Span>,
    ) -> Option<(Arc<Function>, BodyDependencies)> {
        let body = self.incoming.remove(&id)?;
        let mut function = Function {
            id,
            signature: signature.clone(),
            locals: body.locals,
            blocks: body.blocks,
            trait_contract,
            effects: ir::Effects::default(),
            callees: Vec::new(),
            address_taken: Vec::new(),
            has_staging: false,
            iteration_bound: body.iteration_bound,
        };
        function.summarize();
        Some((Arc::new(function), body.dependencies))
    }

    pub(super) fn wants(&self, id: usize) -> bool {
        self.destinations.contains_key(&id)
    }

    pub(super) fn record(&mut self, f: &Function, deps: &BodyDependencies) {
        let out = &mut self.outgoing[self.destinations[&f.id]].bytes;
        let start = out.len();
        if start + 4 > MAX_BYTES {
            return;
        }
        out.extend_from_slice(&[0; 4]);
        // Tuple order follows Body. Embedded functions and inline C reject
        // serialization, so only that function is left for fresh lowering.
        let fields = (f.id, &f.locals, &f.blocks, &f.iteration_bound, deps);
        if bincode::DefaultOptions::new()
            .serialize_into(Limited(out), &fields)
            .is_err()
        {
            out.truncate(start);
        } else {
            let size = (out.len() - start - 4) as u32;
            out[start..start + 4].copy_from_slice(&size.to_le_bytes());
        }
    }

    pub(super) fn publish(self) {
        for output in self.outgoing {
            if !output.bytes.is_empty() {
                let _ = self.store.store(&output.key, &output.bytes);
            }
        }
    }
}

fn decode(mut bytes: &[u8], ids: &[usize]) -> Option<HashMap<usize, Body>> {
    if bytes.len() > MAX_BYTES {
        return None;
    }
    let mut bodies = HashMap::new();
    while !bytes.is_empty() {
        let size = u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?) as usize;
        let (frame, rest) = bytes[4..].split_at_checked(size)?;
        let body: Body = bincode::DefaultOptions::new()
            .reject_trailing_bytes()
            .deserialize(frame)
            .ok()?;
        bytes = rest;
        if ids.binary_search(&body.id).is_err() || bodies.insert(body.id, body).is_some() {
            return None;
        }
    }
    Some(bodies)
}

// Cap expansion of shared record definitions while encoding, not after
// duplicating a potentially large graph into a temporary buffer.
struct Limited<'a>(&'a mut Vec<u8>);
impl Write for Limited<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_BYTES - self.0.len() {
            return Err(io::Error::other("typed module exceeds cache limit"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct SignatureBytes(Vec<u8>);
impl Hasher for SignatureBytes {
    fn write(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
    }
    fn finish(&self) -> u64 {
        unreachable!("use the complete signature encoding")
    }
}

fn key(
    project: &Project,
    signatures: &[Signature],
    module: usize,
    ids: &[usize],
) -> Option<String> {
    let mut hash = blake3::Hasher::new();
    hash.update(b"hue-typed-v1");
    hash.update(env!("HUE_PROOF_BUILD").as_bytes());
    hash.update(&[
        project.source_os as u8,
        project.shader_backend.key(),
        project.target as u8,
        project.c_abi as u8,
        project.ape as u8,
        // An unnamed external profile can share the target projection but
        // still requires fixed backing rather than native activation regions.
        project.native_virtual_data_stacks() as u8,
    ]);
    hash.update(&crate::target::feature_key(project.external_target.as_ref(), project.target, project.firmware));
    hash.update(&module.to_le_bytes());
    // Dependency probes name modules by index. Rebind paths on relocation,
    // but never probe a different graph with an old module number.
    hash.update(&project.modules.len().to_le_bytes());
    for (index, info) in project.modules.iter().enumerate() {
        let name = project.qualified_module(index);
        hash.update(&name.len().to_le_bytes());
        hash.update(name.as_bytes());
        hash.update(&info.file.to_le_bytes());
    }
    let mut buf = SignatureBytes(Vec::new());
    for &id in ids {
        let entry = &project.functions[id];
        // Compare the resolved, expanded syntax, including spans and every
        // directive. Source bytes alone miss generated and substituted items.
        buf.0.clear();
        let ast = (
            id,
            &entry.function,
            entry.trait_contract,
            entry.visibility,
            entry.trait_allocation,
            entry.trait_ensures,
        );
        bincode::DefaultOptions::new()
            .serialize_into(Limited(&mut buf.0), &ast)
            .ok()?;
        hash.update(&buf.0.len().to_le_bytes());
        hash.update(&buf.0);
        buf.0.clear();
        signatures[id].hash(&mut buf);
        hash.update(&buf.0.len().to_le_bytes());
        hash.update(&buf.0);
    }
    Some(hash.finalize().to_hex().to_string())
}
