use crate::ir::Function;
use std::sync::Arc;

/// Returns callee-first layers of strongly connected components. A component
/// can contain recursive calls; every callee outside it is in an earlier layer.
pub(crate) fn schedule(functions: &[Arc<Function>]) -> Vec<Vec<Vec<usize>>> {
    let edges: Vec<_> = functions.iter().map(|f| f.callees.as_slice()).collect();
    schedule_edges(&edges)
}

fn schedule_edges(edges: &[&[usize]]) -> Vec<Vec<Vec<usize>>> {
    let mut callers = vec![Vec::new(); edges.len()];
    for (caller, callees) in edges.iter().enumerate() {
        for &callee in *callees {
            callers[callee].push(caller);
        }
    }

    // Kosaraju's second pass visits components in caller-before-callee order.
    let mut components = Vec::<Vec<usize>>::new();
    let mut component_of = vec![usize::MAX; edges.len()];
    let mut stack = Vec::new();
    for vertex in finishing_order(edges).into_iter().rev() {
        if component_of[vertex] != usize::MAX {
            continue;
        }
        let component = components.len();
        let mut members = Vec::new();
        component_of[vertex] = component;
        stack.push(vertex);
        while let Some(current) = stack.pop() {
            members.push(current);
            for &caller in &callers[current] {
                if component_of[caller] == usize::MAX {
                    component_of[caller] = component;
                    stack.push(caller);
                }
            }
        }
        members.sort_unstable();
        components.push(members);
    }

    let mut depth = vec![0; components.len()];
    let mut layers: Vec<Vec<Vec<usize>>> = Vec::new();
    for (component, members) in components.into_iter().enumerate().rev() {
        let layer = members
            .iter()
            .flat_map(|&member| edges[member])
            .map(|&callee| component_of[callee])
            .filter(|&callee| callee != component)
            .map(|callee| depth[callee] + 1)
            .max()
            .unwrap_or(0);
        depth[component] = layer;
        if layer == layers.len() {
            layers.push(Vec::new());
        }
        layers[layer].push(members);
    }
    for layer in &mut layers {
        layer.sort_unstable_by_key(|component| component[0]);
    }
    layers
}

fn finishing_order(edges: &[&[usize]]) -> Vec<usize> {
    let mut seen = vec![false; edges.len()];
    let mut finished = Vec::with_capacity(edges.len());
    let mut stack = Vec::new();
    for vertex in 0..edges.len() {
        if std::mem::replace(&mut seen[vertex], true) {
            continue;
        }
        stack.push((vertex, edges[vertex].iter()));
        while let Some((current, callees)) = stack.last_mut() {
            if let Some(&callee) = callees.next() {
                if !std::mem::replace(&mut seen[callee], true) {
                    stack.push((callee, edges[callee].iter()));
                }
            } else {
                finished.push(*current);
                stack.pop();
            }
        }
    }
    finished
}

#[cfg(test)]
mod tests {
    use super::schedule_edges;

    #[test]
    fn schedules_callees_before_callers_instead_of_using_function_ids() {
        let edges: &[&[usize]] = &[&[2], &[], &[1]];
        assert_eq!(
            schedule_edges(edges),
            vec![vec![vec![1]], vec![vec![2]], vec![vec![0]]]
        );
    }

    #[test]
    fn groups_mutual_recursion_and_self_recursion() {
        let edges: &[&[usize]] = &[&[2], &[1], &[3, 1], &[2]];
        assert_eq!(
            schedule_edges(edges),
            vec![vec![vec![1]], vec![vec![2, 3]], vec![vec![0]]]
        );
    }

    #[test]
    fn groups_independent_components_into_repeatable_layers() {
        let edges: &[&[usize]] = &[&[3, 1], &[], &[4], &[], &[], &[]];
        let reordered: &[&[usize]] = &[&[1, 3], &[], &[4], &[], &[], &[]];
        let expected = vec![
            vec![vec![1], vec![3], vec![4], vec![5]],
            vec![vec![0], vec![2]],
        ];
        assert_eq!(schedule_edges(edges), expected);
        assert_eq!(schedule_edges(reordered), expected);
        assert!(schedule_edges(&[]).is_empty());
    }

    #[test]
    fn schedules_a_deep_chain_iteratively() {
        const FUNCTIONS: usize = 16_384;
        let targets: Vec<_> = (1..FUNCTIONS).map(|id| [id]).collect();
        let edges: Vec<&[usize]> = targets
            .iter()
            .map(|target| target.as_slice())
            .chain([&[][..]])
            .collect();
        let layers = schedule_edges(&edges);
        assert_eq!(layers.len(), FUNCTIONS);
        for (id, layer) in (0..FUNCTIONS).rev().zip(layers) {
            assert_eq!(layer, vec![vec![id]]);
        }
    }
}
