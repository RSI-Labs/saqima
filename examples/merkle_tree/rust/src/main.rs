//! Deterministic Merkle-tree benchmark matching
//! `examples/merkle_tree/main.sqi`.
//!
//! Leaves are 32-byte FNV-1a hashes; internal nodes use the same 32-bit
//! avalanche mix as the Saqima version. The program builds a full binary tree
//! and verifies a large sample of leaf paths.

use std::env;
use std::process::ExitCode;

fn leaf_hash(index: u32) -> u32 {
    let mut hash: u32 = 2_166_136_261;
    let mut offset: u32 = 0;
    while offset < 32 {
        let byte = index.wrapping_mul(31).wrapping_add(offset.wrapping_mul(17)) & 255;
        hash = (hash ^ byte).wrapping_mul(16_777_619);
        offset += 1;
    }
    hash
}

fn mix(left: u32, right: u32) -> u32 {
    let mut hash = left ^ right.wrapping_mul(0x9e37_79b9);
    hash ^= hash >> 16;
    hash = hash.wrapping_mul(0x85eb_ca6b);
    hash ^= hash >> 13;
    hash = hash.wrapping_mul(0xc2b2_ae35);
    hash ^ (hash >> 16)
}

fn build_tree(leaves: usize) -> Vec<u32> {
    let mut tree = vec![0u32; leaves * 2];
    for index in 0..leaves {
        tree[leaves + index] = leaf_hash(index as u32);
    }
    for node in (1..leaves).rev() {
        tree[node] = mix(tree[node * 2], tree[node * 2 + 1]);
    }
    tree
}

fn verify_leaf(tree: &[u32], leaves: usize, leaf: usize, root: u32) -> bool {
    let mut index = leaves + leaf;
    let mut hash = tree[index];
    while index > 1 {
        let sibling = tree[index ^ 1];
        if index & 1 == 0 {
            hash = mix(hash, sibling);
        } else {
            hash = mix(sibling, hash);
        }
        index /= 2;
    }
    hash == root
}

fn main() -> ExitCode {
    let leaves: usize = 1 << 22;
    let checks: usize = if env::var_os("MERKLE_BUILD_ONLY").is_some() {
        0
    } else {
        4_000_000
    };
    let tree = build_tree(leaves);
    let root = tree[1];
    let tampered_ok = verify_leaf(&tree, leaves, 0, root ^ 1);
    let mask = (leaves - 1) as u32;
    let mut valid = 0usize;
    for check in 0..checks {
        let leaf = ((check as u32).wrapping_mul(2_654_435_761) & mask) as usize;
        if verify_leaf(&tree, leaves, leaf, root) {
            valid += 1;
        }
    }
    println!("{root}");
    println!("{valid}");
    if valid == checks && !tampered_ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}
