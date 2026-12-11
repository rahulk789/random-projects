use std::collections::VecDeque;

pub fn bfs(graph: Vec<Vec<i32>>) {
    let mut q = VecDeque::<i32>::with_capacity();
    let visited = Vec::<bool>::with_capacity(grid.len());
    let mut ans = Vec::<i32>::new_withcapa();
    while !q.is_empty() {
        curr = q.pop_front();
        ans.push(curr);
        for x in 0..graph[curr] {
            if !visited[x] {
                visited[x] = true;
                q.push(x);
            }
        }
    }
}
