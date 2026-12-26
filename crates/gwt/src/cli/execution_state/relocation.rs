//! Keep the immutable generation identity across an explicitly confirmed move.
//! The trusted repository owns the mapping, never the checkout mirror.

use super::*;
use crate::cli::trusted_store;
use std::collections::BTreeMap;

const MOVES: &str = "execution-worktree-moves.json";
pub(super) const HINT: &str = "This checkout matches a generation bound elsewhere. If it moved, stop its sessions and run execution.rebind here with params.previous_worktree set to the former absolute path.";

pub(super) fn matching_mirror(worktree: &Path, ledger: &ExecutionGenerationLedger) -> bool {
    let Ok(bytes) = fs::read(generation_pointer_path(worktree)) else {
        return false;
    };
    let Ok(pointer) = serde_json::from_slice(&bytes) else {
        return false;
    };
    fs::read_to_string(state_path(worktree))
        .is_ok_and(|projection| validate_generation_pointer(&pointer, ledger, &projection).is_ok())
}

pub(super) fn has_unbound_mirror(worktree: &Path) -> bool {
    let Ok(bytes) = fs::read(generation_pointer_path(worktree)) else {
        return false;
    };
    let Ok(pointer) = serde_json::from_slice::<ExecutionGenerationPointer>(&bytes) else {
        return false;
    };
    let Ok(context) = GenerationTransactionContext::resolve(worktree, pointer.owner) else {
        return false;
    };
    if !matches!(read_generation_pointer_contents(worktree), Ok(None)) {
        return false;
    }
    let Ok(Some(ledger)) = read_validated_owner_ledger(&context) else {
        return false;
    };
    ledger.current_generation().is_some_and(|generation| {
        generation.identity.worktree_binding_hash != context.worktree_binding_hash
    }) && matching_mirror(worktree, &ledger)
}

/// The file [`read_moves`] reads.
pub(super) fn moves_path(root: &Path) -> std::path::PathBuf {
    root.join(MOVES)
}

// Original binding -> current physical path hash. No chained lookups.
pub(super) fn read_moves(root: &Path) -> io::Result<BTreeMap<String, String>> {
    let Some(body) = trusted_store::read_from_resolved_dir(root, MOVES)? else {
        return Ok(BTreeMap::new());
    };
    let moves: BTreeMap<String, String> = serde_json::from_str(&body)?;
    let mut destinations = std::collections::HashSet::new();
    for (original, current) in &moves {
        if [original, current]
            .iter()
            .any(|hash| hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()))
            || moves.contains_key(current)
            || !destinations.insert(current)
        {
            return Err(invalid_generation_data(
                "invalid or ambiguous execution worktree moves",
            ));
        }
    }
    Ok(moves)
}

/// The path hash that currently carries the generation binding `original`.
pub(super) fn physical_binding(root: &Path, original: &str) -> io::Result<String> {
    Ok(read_moves(root)?
        .remove(original)
        .unwrap_or_else(|| original.to_string()))
}

pub(super) fn binding(dir: &Path, canonical: &Path) -> io::Result<String> {
    let root = dir
        .parent()
        .ok_or_else(|| invalid_generation_data("missing trusted root"))?;
    binding_among(&read_moves(root)?, canonical)
}

/// [`binding`] for a caller that resolves many worktrees of one repository.
pub(super) fn binding_among(
    moves: &BTreeMap<String, String>,
    canonical: &Path,
) -> io::Result<String> {
    let physical = canonical_worktree_binding_hash(canonical);
    if let Some(destination) = moves.get(&physical) {
        return Err(generation_conflict(format!(
            "worktree binding {physical} already moved to {destination}"
        )));
    }
    Ok(moves
        .iter()
        .find_map(|(original, current)| (*current == physical).then(|| original.clone()))
        .unwrap_or(physical))
}

pub(super) fn rebind(worktree: &Path, previous: &Path) -> io::Result<ExecutionOwnerKey> {
    if !previous.is_absolute() || previous.try_exists()? {
        return Err(generation_conflict(
            "previous_worktree must be an absent absolute path",
        ));
    }
    // The mirror only selects a candidate. Both files must agree with the
    // repository's validated ledger AND the previous trusted publication.
    let pointer: ExecutionGenerationPointer =
        serde_json::from_str(&fs::read_to_string(generation_pointer_path(worktree))?)?;
    let owner = pointer.owner;
    with_generation_activation_leases(worktree, owner, |context| {
        let root = context
            .worktree_trusted_dir
            .parent()
            .expect("resolved trusted root");
        let old = canonical_worktree_binding_hash(previous);
        let new = canonical_worktree_binding_hash(&context.worktree);
        let source = root.join(&old[..16]);
        let ledger = read_validated_owner_ledger(context)?
            .ok_or_else(|| invalid_generation_data("no owner ledger in this repository"))?;
        let current = ledger
            .current_generation()
            .ok_or_else(|| invalid_generation_data("missing current generation"))?;
        let original = &current.identity.worktree_binding_hash;
        let projection = fs::read_to_string(state_path(worktree))?;
        validate_generation_pointer(&pointer, &ledger, &projection)?;
        let prior = GenerationTransactionContext {
            worktree_trusted_dir: source,
            ..context.clone()
        };
        validate_worktree_generation_publication(&prior, &ledger)?;
        let destination = &context.worktree_trusted_dir;
        if let Some(existing) =
            trusted_store::read_from_resolved_dir(destination, "execution-control.json")?
        {
            if existing != projection {
                return Err(generation_conflict(
                    "destination already holds another execution",
                ));
            }
        }
        if trusted_store::read_from_resolved_dir(destination, GENERATION_POINTER_FILE)?.is_some() {
            validate_worktree_generation_publication(context, &ledger)?;
        }
        trusted_store::with_write_lease_for_resolved_dir(root, || {
            context.validate_unchanged()?;
            let mut moves = read_moves(root)?;
            let bound = moves.get(original).unwrap_or(original);
            if previous.try_exists()?
                || (bound != &old && bound != &new)
                || (context.worktree_binding_hash != new
                    && &context.worktree_binding_hash != original)
            {
                return Err(generation_conflict(
                    "previous path does not own this generation or destination is occupied",
                ));
            }
            if bound == &old {
                moves.insert(original.clone(), new.clone());
                trusted_store::write_to_resolved_dir(root, MOVES, &serde_json::to_vec(&moves)?)?;
            }
            Ok(())
        })?;
        // Publish last. A retry after interruption uses the same mapping and
        // replaces only a missing or already identical projection/pointer.
        let rebound = GenerationTransactionContext {
            worktree_binding_hash: original.clone(),
            ..context.clone()
        };
        write_execution_projection(&rebound, &projection)?;
        write_generation_pointer(&rebound, &ledger, &projection)?;
        validate_worktree_generation_publication(&rebound, &ledger)?;
        Ok(owner)
    })
}
