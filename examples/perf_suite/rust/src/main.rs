//! Rust counterparts for the 30 Saqima workloads in
//! `examples/perf_suite/main.sqi`. Select with `CASE=0..29`.

use std::env;
use std::process::ExitCode;

struct Rng {
    state: u32,
}

impl Rng {
    fn new(seed: u32) -> Self {
        Self { state: seed }
    }

    fn next(&mut self) -> u32 {
        self.state = self
            .state
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        self.state
    }
}

fn sift_down(data: &mut [u32], root: usize, end: usize) {
    let mut node = root;
    loop {
        let child = node * 2 + 1;
        if child > end {
            break;
        }
        let mut swap = child;
        if child < end && data[child] < data[child + 1] {
            swap = child + 1;
        }
        if data[node] < data[swap] {
            data.swap(node, swap);
            node = swap;
        } else {
            break;
        }
    }
}

fn case_sort() -> u32 {
    let count = 2_000_000usize;
    let mut data = vec![0u32; count];
    let mut rng = Rng::new(12345);
    for value in data.iter_mut() {
        *value = rng.next();
    }
    let mut start = count / 2;
    while start > 0 {
        start -= 1;
        sift_down(&mut data, start, count - 1);
    }
    let mut end = count - 1;
    while end > 0 {
        data.swap(0, end);
        sift_down(&mut data, 0, end - 1);
        end -= 1;
    }
    data.iter().fold(0u32, |acc, value| acc ^ value)
}

fn case_matrix() -> u32 {
    let size = 512usize;
    let cells = size * size;
    let mut left = vec![0u32; cells];
    let mut right = vec![0u32; cells];
    let mut out = vec![0u32; cells];
    let mut rng = Rng::new(2222);
    for index in 0..cells {
        left[index] = rng.next() % 1000;
        right[index] = rng.next() % 1000;
    }
    for row in 0..size {
        for column in 0..size {
            let mut sum = 0u32;
            for inner in 0..size {
                sum += left[row * size + inner] * right[inner * size + column];
            }
            out[row * size + column] = sum % 1_000_000_007;
        }
    }
    out.iter().fold(0u32, |acc, value| acc ^ value)
}

fn case_bfs() -> u32 {
    let width = 2048usize;
    let height = 2048usize;
    let count = width * height;
    let mut distance = vec![0xffff_ffffu32; count];
    let mut queue = vec![0u32; count];
    let mut visited = 0u32;
    for _ in 0..8 {
        distance.fill(0xffff_ffff);
        distance[0] = 0;
        queue[0] = 0;
        let mut head = 0usize;
        let mut tail = 1usize;
        while head < tail {
            let node = queue[head] as usize;
            head += 1;
            let x = node % width;
            let depth = distance[node] + 1;
            if x > 0 {
                let next = node - 1;
                if distance[next] == 0xffff_ffff {
                    distance[next] = depth;
                    queue[tail] = next as u32;
                    tail += 1;
                }
            }
            if x + 1 < width {
                let next = node + 1;
                if distance[next] == 0xffff_ffff {
                    distance[next] = depth;
                    queue[tail] = next as u32;
                    tail += 1;
                }
            }
            if node >= width {
                let next = node - width;
                if distance[next] == 0xffff_ffff {
                    distance[next] = depth;
                    queue[tail] = next as u32;
                    tail += 1;
                }
            }
            if node + width < count {
                let next = node + width;
                if distance[next] == 0xffff_ffff {
                    distance[next] = depth;
                    queue[tail] = next as u32;
                    tail += 1;
                }
            }
        }
        visited += distance
            .iter()
            .filter(|value| **value != 0xffff_ffff)
            .count() as u32;
    }
    visited
}

fn case_dp() -> u32 {
    let size = 8192usize;
    let mut first = vec![0u32; size];
    let mut second = vec![0u32; size];
    let mut rng = Rng::new(3333);
    for index in 0..size {
        first[index] = rng.next() % 4;
        second[index] = rng.next() % 4;
    }
    let mut previous = vec![0u32; size + 1];
    let mut current = vec![0u32; size + 1];
    let mut column = 0usize;
    while column <= size {
        previous[column] = column as u32;
        column += 1;
    }
    for row in 1..=size {
        current[0] = row as u32;
        for column in 1..=size {
            let mut best = previous[column - 1];
            if first[row - 1] != second[column - 1] {
                best += 1;
            }
            let delete = previous[column] + 1;
            if delete < best {
                best = delete;
            }
            let insert = current[column - 1] + 1;
            if insert < best {
                best = insert;
            }
            current[column] = best;
        }
        std::mem::swap(&mut previous, &mut current);
    }
    previous[size]
}

fn case_hash() -> u32 {
    let keys = 4_000_000usize;
    let slots = 1usize << 23;
    let mask = (slots - 1) as u32;
    let mut table = vec![0u32; slots];
    let mut key_buf = vec![0u32; keys];
    let mut rng = Rng::new(4444);
    for key in key_buf.iter_mut() {
        *key = rng.next() | 1;
        let mut slot = (key.wrapping_mul(2_654_435_761) & mask) as usize;
        while table[slot] != 0 {
            slot = (slot + 1) & (slots - 1);
        }
        table[slot] = *key;
    }
    let mut found = 0u32;
    for key in key_buf {
        let mut slot = (key.wrapping_mul(2_654_435_761) & mask) as usize;
        let mut entry = table[slot];
        while entry != 0 && entry != key {
            slot = (slot + 1) & (slots - 1);
            entry = table[slot];
        }
        if entry == key {
            found += 1;
        }
    }
    found
}

fn case_sieve() -> u32 {
    let limit = 100_000_000usize;
    let words = limit.div_ceil(32);
    let mut bits = vec![0xffff_ffffu32; words + 1];
    bits[0] &= 0xffff_fffc;
    let mut candidate = 2usize;
    while candidate * candidate <= limit {
        let word = candidate / 32;
        let mask = 1u32 << (candidate % 32);
        if bits[word] & mask != 0 {
            let mut multiple = candidate * candidate;
            while multiple <= limit {
                let slot = multiple / 32;
                let clear = 1u32 << (multiple % 32);
                bits[slot] &= clear ^ 0xffff_ffff;
                multiple += candidate;
            }
        }
        candidate += 1;
    }
    let mut primes = 0u32;
    for candidate in 2..=limit {
        let word = candidate / 32;
        let mask = 1u32 << (candidate % 32);
        if bits[word] & mask != 0 {
            primes += 1;
        }
    }
    primes
}

fn case_rle() -> u32 {
    let count = 16_000_000usize;
    let mut data = vec![0u32; count];
    let mut rng = Rng::new(5555);
    let mut index = 0usize;
    let mut value = 0u32;
    while index < count {
        let run = 1 + (rng.next() % 64) as usize;
        let mut offset = 0usize;
        while offset < run && index < count {
            data[index] = value;
            index += 1;
            offset += 1;
        }
        value = value.wrapping_add(1);
    }
    let mut total = 0u32;
    for round in 0..4u32 {
        let mut encoded = Vec::new();
        index = 0;
        while index < count {
            let item = data[index];
            let mut run = 1usize;
            while index + run < count && data[index + run] == item {
                run += 1;
            }
            encoded.push(run as u32);
            encoded.push(item);
            index += run;
        }
        let mut checksum = 0u32;
        let mut cursor = 0usize;
        while cursor < encoded.len() {
            let run = encoded[cursor] as usize;
            let item = encoded[cursor + 1];
            for _ in 0..run {
                checksum ^= item;
            }
            cursor += 2;
        }
        total = total
            .wrapping_add(checksum)
            .wrapping_add(encoded.len() as u32)
            .wrapping_add(round);
    }
    total
}

fn case_crc() -> u32 {
    let mut table = vec![0u32; 256];
    let mut index = 0usize;
    while index < 256 {
        let mut value = index as u32;
        let mut bit = 0;
        while bit < 8 {
            if value & 1 != 0 {
                value = 0xedb8_8320 ^ (value >> 1);
            } else {
                value >>= 1;
            }
            bit += 1;
        }
        table[index] = value;
        index += 1;
    }
    let words = 16_000_000usize;
    let mut data = vec![0u32; words];
    let mut rng = Rng::new(6666);
    for value in data.iter_mut() {
        *value = rng.next();
    }
    let mut crc = 0xffff_ffffu32;
    for word in data {
        for byte in 0..4 {
            let value = (word >> (byte * 8)) & 255;
            crc = table[((crc ^ value) & 255) as usize] ^ (crc >> 8);
        }
    }
    crc ^ 0xffff_ffff
}

fn case_search() -> u32 {
    let count = 1_000_000usize;
    let mut data = vec![0u32; count];
    for (index, value) in data.iter_mut().enumerate() {
        *value = (index as u32) * 2;
    }
    let queries = 3_000_000usize;
    let mut rng = Rng::new(7777);
    let mut found = 0u32;
    for _ in 0..queries {
        let needle = rng.next() % (count as u32 * 2);
        let mut low = 0isize;
        let mut high = count as isize - 1;
        let mut hit = false;
        while low <= high {
            let middle = (low + high) / 2;
            let value = data[middle as usize];
            if value == needle {
                hit = true;
                break;
            } else if value < needle {
                low = middle + 1;
            } else {
                high = middle - 1;
            }
        }
        if hit {
            found += 1;
        }
    }
    found
}

fn case_mandelbrot() -> u32 {
    let width = 2048usize;
    let height = 2048usize;
    let max_iter = 100i64;
    let mut checksum = 0u32;
    for y in 0..height {
        let ci = (y as i64) * 2 - 1024;
        for x in 0..width {
            let cr = (x as i64) * 3 - 2048;
            let mut zr = 0i64;
            let mut zi = 0i64;
            let mut iteration = 0i64;
            while iteration < max_iter {
                let zr2 = (zr * zr) >> 10;
                let zi2 = (zi * zi) >> 10;
                if zr2 + zi2 > 4_194_304 {
                    break;
                }
                zi = ((2 * zr * zi) >> 10) + ci;
                zr = zr2 - zi2 + cr;
                iteration += 1;
            }
            checksum ^= iteration as u32;
        }
    }
    checksum
}

fn heap_push(heap: &mut [u32], size: usize, value: u32) -> usize {
    heap[size] = value;
    let mut index = size;
    while index > 0 {
        let parent = (index - 1) / 2;
        if heap[parent] <= heap[index] {
            break;
        }
        heap.swap(parent, index);
        index = parent;
    }
    size + 1
}

fn heap_pop(heap: &mut [u32], size: usize) -> (u32, usize) {
    let root = heap[0];
    let next_size = size - 1;
    if next_size > 0 {
        heap[0] = heap[size - 1];
        let mut index = 0usize;
        loop {
            let left = index * 2 + 1;
            if left >= next_size {
                break;
            }
            let mut child = left;
            if left + 1 < next_size && heap[left + 1] < heap[left] {
                child = left + 1;
            }
            if heap[index] <= heap[child] {
                break;
            }
            heap.swap(index, child);
            index = child;
        }
    }
    (root, next_size)
}

fn bit_set(buf: &mut [u32], index: usize) {
    let word = index / 32;
    let mask = 1u32 << (index % 32);
    buf[word] |= mask;
}

fn bit_test(buf: &[u32], index: usize) -> bool {
    let word = index / 32;
    let mask = 1u32 << (index % 32);
    (buf[word] & mask) != 0
}

fn case_radix_sort() -> u32 {
    let count = 8_000_000usize;
    let mut data = vec![0u32; count];
    let mut temp = vec![0u32; count];
    let mut counts = vec![0u32; 256];
    let mut rng = Rng::new(10101);
    for value in data.iter_mut() {
        *value = rng.next();
    }
    for pass in 0..4 {
        counts.fill(0);
        for value in &data {
            let digit = ((*value >> (pass * 8)) & 255) as usize;
            counts[digit] += 1;
        }
        let mut sum = 0u32;
        for count in counts.iter_mut() {
            let amount = *count;
            *count = sum;
            sum += amount;
        }
        for value in &data {
            let digit = ((*value >> (pass * 8)) & 255) as usize;
            let position = counts[digit] as usize;
            temp[position] = *value;
            counts[digit] += 1;
        }
        std::mem::swap(&mut data, &mut temp);
    }
    data.iter().fold(0u32, |acc, value| acc ^ value)
}

fn case_merge_sort() -> u32 {
    let count = 2_000_000usize;
    let mut source = vec![0u32; count];
    let mut target = vec![0u32; count];
    let mut rng = Rng::new(10102);
    for value in source.iter_mut() {
        *value = rng.next();
    }
    let mut width = 1usize;
    while width < count {
        let mut left = 0usize;
        while left < count {
            let middle = (left + width).min(count);
            let right = (left + width * 2).min(count);
            let mut i = left;
            let mut j = middle;
            let mut k = left;
            while i < middle && j < right {
                if source[i] <= source[j] {
                    target[k] = source[i];
                    i += 1;
                } else {
                    target[k] = source[j];
                    j += 1;
                }
                k += 1;
            }
            while i < middle {
                target[k] = source[i];
                i += 1;
                k += 1;
            }
            while j < right {
                target[k] = source[j];
                j += 1;
                k += 1;
            }
            left += width * 2;
        }
        std::mem::swap(&mut source, &mut target);
        width *= 2;
    }
    source.iter().fold(0u32, |acc, value| acc ^ value)
}

fn case_convolution() -> u32 {
    let count = 2_000_000usize;
    let kernel_len = 64usize;
    let mut data = vec![0u32; count];
    let mut kernel = vec![0u32; kernel_len];
    let mut rng = Rng::new(10103);
    for value in data.iter_mut() {
        *value = rng.next() % 1000;
    }
    for value in kernel.iter_mut() {
        *value = rng.next() % 1000;
    }
    let mut checksum = 0u32;
    for index in 0..count {
        let mut sum = 0u32;
        let taps = kernel_len.min(count - index);
        for tap in 0..taps {
            sum += data[index + tap] * kernel[tap];
        }
        checksum ^= sum;
    }
    checksum
}

fn case_spmv() -> u32 {
    let rows = 262_144usize;
    let per_row = 32usize;
    let edges = rows * per_row;
    let mut row_ptr = vec![0u32; rows + 1];
    let mut columns = vec![0u32; edges];
    let mut values = vec![0u32; edges];
    let mut vector = vec![0u32; rows];
    let mut out = vec![0u32; rows];
    for (index, value) in vector.iter_mut().enumerate() {
        *value = (index % 1000) as u32;
    }
    let mut edge = 0usize;
    for row in 0..rows {
        for slot in 0..per_row {
            let column = (row * 17 + slot * 31) % rows;
            columns[edge] = column as u32;
            values[edge] = ((row + slot) % 1000) as u32;
            edge += 1;
        }
        row_ptr[row + 1] = edge as u32;
    }
    let mut checksum = 0u32;
    for row in 0..rows {
        let mut sum = 0u32;
        let start = row_ptr[row] as usize;
        let end = row_ptr[row + 1] as usize;
        for cursor in start..end {
            let column = columns[cursor] as usize;
            sum += values[cursor] * vector[column];
        }
        out[row] = sum;
        checksum ^= sum;
    }
    checksum
}

fn case_dijkstra() -> u32 {
    let width = 512usize;
    let height = 512usize;
    let count = width * height;
    let mask = (count - 1) as u32;
    let mut distance = vec![0xffff_ffffu32; count];
    let mut heap = vec![0u32; count * 8];
    distance[0] = 0;
    let mut heap_size = 0usize;
    heap_size = heap_push(&mut heap, heap_size, 0);
    while heap_size > 0 {
        let (key, next_size) = heap_pop(&mut heap, heap_size);
        heap_size = next_size;
        let node = (key & mask) as usize;
        let depth = key >> 18;
        if depth == distance[node] {
            let x = node % width;
            for step in 0..4 {
                let next = match step {
                    0 if x > 0 => Some(node - 1),
                    1 if x + 1 < width => Some(node + 1),
                    2 if node >= width => Some(node - width),
                    3 if node + width < count => Some(node + width),
                    _ => None,
                };
                if let Some(next) = next {
                    let weight = ((next as u32)
                        .wrapping_mul(1_103_515_245)
                        .wrapping_add(12_345)
                        % 9)
                        + 1;
                    let candidate = depth + weight;
                    if candidate < distance[next] {
                        distance[next] = candidate;
                        heap_size =
                            heap_push(&mut heap, heap_size, (candidate << 18) | (next as u32));
                    }
                }
            }
        }
    }
    distance.iter().fold(0u32, |acc, value| acc ^ value)
}

fn uf_find(parent: &mut [u32], mut value: usize) -> usize {
    let mut root = value;
    while parent[root] as usize != root {
        root = parent[root] as usize;
    }
    while value != root {
        let next = parent[value] as usize;
        parent[value] = root as u32;
        value = next;
    }
    root
}

fn uf_union(parent: &mut [u32], ranks: &mut [u32], left: usize, right: usize) {
    let a = uf_find(parent, left);
    let b = uf_find(parent, right);
    if a != b {
        if ranks[a] < ranks[b] {
            parent[a] = b as u32;
        } else if ranks[a] > ranks[b] {
            parent[b] = a as u32;
        } else {
            parent[b] = a as u32;
            ranks[a] += 1;
        }
    }
}

fn case_bloom() -> u32 {
    let keys = 8_000_000usize;
    let bits = 1usize << 26;
    let mask = (bits - 1) as u32;
    let words = bits.div_ceil(32);
    let mut filter = vec![0u32; words + 1];
    let mut rng = Rng::new(15151);
    for _ in 0..keys {
        let key = rng.next();
        bit_set(
            &mut filter,
            (key.wrapping_mul(2_654_435_761) & mask) as usize,
        );
        bit_set(
            &mut filter,
            (key.wrapping_mul(2_246_822_519) & mask) as usize,
        );
        bit_set(
            &mut filter,
            (key.wrapping_mul(3_266_489_917) & mask) as usize,
        );
    }
    let mut rng = Rng::new(15151);
    let mut found = 0u32;
    for _ in 0..keys {
        let key = rng.next();
        let a = bit_test(&filter, (key.wrapping_mul(2_654_435_761) & mask) as usize);
        let b = bit_test(&filter, (key.wrapping_mul(2_246_822_519) & mask) as usize);
        let c = bit_test(&filter, (key.wrapping_mul(3_266_489_917) & mask) as usize);
        if a && b && c {
            found += 1;
        }
    }
    found
}

fn case_union_find() -> u32 {
    let count = 4_000_000usize;
    let mut parent = vec![0u32; count];
    let mut ranks = vec![0u32; count];
    for (index, value) in parent.iter_mut().enumerate() {
        *value = index as u32;
    }
    let mut rng = Rng::new(16161);
    for _ in 0..8_000_000 {
        let left = (rng.next() % count as u32) as usize;
        let right = (rng.next() % count as u32) as usize;
        uf_union(&mut parent, &mut ranks, left, right);
    }
    let mut roots = 0u32;
    let mut index = 0usize;
    while index < count {
        if parent[index] as usize == index {
            roots += 1;
        }
        index += 1;
    }
    roots
}

fn case_binary_heap() -> u32 {
    let count = 4_000_000usize;
    let mut heap = vec![0u32; count + 1];
    let mut rng = Rng::new(17171);
    let mut size = 0usize;
    for _ in 0..count {
        size = heap_push(&mut heap, size, rng.next());
    }
    let mut checksum = 0u32;
    while size > 0 {
        let (value, next_size) = heap_pop(&mut heap, size);
        size = next_size;
        checksum ^= value;
    }
    checksum
}

fn case_topological_sort() -> u32 {
    let nodes = 1_000_000usize;
    let degree = 4usize;
    let edges_count = nodes * degree;
    let mut row_ptr = vec![0u32; nodes + 1];
    let mut edges = vec![0u32; edges_count];
    let mut indegree = vec![0u32; nodes];
    let mut queue = vec![0u32; nodes];
    let mut edge = 0usize;
    for node in 0..nodes {
        let mut slot = 0usize;
        while slot < degree && node + 1 < nodes {
            let span = (nodes - node - 1) as u32;
            let offset = ((node as u32)
                .wrapping_mul(1_103_515_245)
                .wrapping_add((slot as u32).wrapping_mul(2_654_435_761)))
                % span;
            let target = node + 1 + offset as usize;
            edges[edge] = target as u32;
            indegree[target] += 1;
            edge += 1;
            slot += 1;
        }
        row_ptr[node + 1] = edge as u32;
    }
    let mut head = 0usize;
    let mut tail = 0usize;
    let mut node = 0usize;
    while node < nodes {
        if indegree[node] == 0 {
            queue[tail] = node as u32;
            tail += 1;
        }
        node += 1;
    }
    let mut visited = 0u32;
    while head < tail {
        let node = queue[head] as usize;
        head += 1;
        visited += 1;
        let start = row_ptr[node] as usize;
        let end = row_ptr[node + 1] as usize;
        let mut cursor = start;
        while cursor < end {
            let target = edges[cursor] as usize;
            let current = indegree[target];
            indegree[target] = current - 1;
            if current == 1 {
                queue[tail] = target as u32;
                tail += 1;
            }
            cursor += 1;
        }
    }
    visited
}

fn case_life() -> u32 {
    let width = 512usize;
    let height = 512usize;
    let count = width * height;
    let mut source = vec![0u32; count];
    let mut target = vec![0u32; count];
    let mut rng = Rng::new(19191);
    for value in source.iter_mut() {
        *value = (rng.next() >> 16) & 1;
    }
    for _ in 0..64 {
        for y in 0..height {
            for x in 0..width {
                let index = y * width + x;
                let mut neighbors = 0u32;
                for dy in -1i32..=1 {
                    for dx in -1i32..=1 {
                        if dx != 0 || dy != 0 {
                            let nx = x as i32 + dx;
                            let ny = y as i32 + dy;
                            if nx >= 0 && nx < width as i32 && ny >= 0 && ny < height as i32 {
                                neighbors += source[ny as usize * width + nx as usize];
                            }
                        }
                    }
                }
                let alive = source[index] == 1;
                target[index] = if alive {
                    u32::from(neighbors == 2 || neighbors == 3)
                } else {
                    u32::from(neighbors == 3)
                };
            }
        }
        std::mem::swap(&mut source, &mut target);
    }
    source.iter().sum()
}

fn queens(
    row: usize,
    size: usize,
    columns: &mut [u32],
    diagonals: &mut [u32],
    anti: &mut [u32],
) -> u32 {
    if row == size {
        return 1;
    }
    let mut total = 0u32;
    for column in 0..size {
        let d1 = row + column;
        let d2 = row + size - column;
        if columns[column] == 0 && diagonals[d1] == 0 && anti[d2] == 0 {
            columns[column] = 1;
            diagonals[d1] = 1;
            anti[d2] = 1;
            total += queens(row + 1, size, columns, diagonals, anti);
            columns[column] = 0;
            diagonals[d1] = 0;
            anti[d2] = 0;
        }
    }
    total
}

fn case_queens() -> u32 {
    let size = 14usize;
    let mut columns = vec![0u32; size];
    let mut diagonals = vec![0u32; size * 2];
    let mut anti = vec![0u32; size * 2];
    queens(0, size, &mut columns, &mut diagonals, &mut anti)
}

fn case_polynomial() -> u32 {
    let size = 8192usize;
    let output_size = size * 2 - 1;
    let mut a = vec![0u32; size];
    let mut b = vec![0u32; size];
    let mut out = vec![0u32; output_size];
    let mut rng = Rng::new(20202);
    for index in 0..size {
        a[index] = rng.next() % 10;
        b[index] = rng.next() % 10;
    }
    let mut left = 0usize;
    while left < size {
        let mut right = 0usize;
        while right < size {
            let position = left + right;
            out[position] += a[left] * b[right];
            right += 1;
        }
        left += 1;
    }
    out.iter().fold(0u32, |acc, value| acc ^ value)
}

fn case_kmp() -> u32 {
    let text_len = 16_000_000usize;
    let pattern_len = 8usize;
    let mut text = vec![0u32; text_len];
    let pattern = vec![0u32; pattern_len];
    let mut table = vec![0u32; pattern_len];
    let mut rng = Rng::new(21212);
    for value in text.iter_mut() {
        *value = (rng.next() >> 16) & 1;
    }
    let mut matched = 0usize;
    for index in 1..pattern_len {
        while matched > 0 && pattern[index] != pattern[matched] {
            matched = table[matched - 1] as usize;
        }
        if pattern[index] == pattern[matched] {
            matched += 1;
        }
        table[index] = matched as u32;
    }
    let mut matches = 0u32;
    matched = 0;
    for value in text {
        while matched > 0 && value != pattern[matched] {
            matched = table[matched - 1] as usize;
        }
        if value == pattern[matched] {
            matched += 1;
        }
        if matched == pattern_len {
            matches += 1;
            matched = table[matched - 1] as usize;
        }
    }
    matches
}

fn case_base64() -> u32 {
    let words = 3_000_000usize;
    let bytes = words * 4;
    let groups = bytes / 3;
    let mut data = vec![0u32; words];
    let mut rng = Rng::new(22222);
    for value in data.iter_mut() {
        *value = rng.next();
    }
    let mut encoded = vec![0u32; groups * 4];
    let mut cursor = 0usize;
    for group in 0..groups {
        let base = group * 3;
        let b0 = (data[base / 4] >> ((base % 4) * 8)) & 255;
        let b1 = (data[(base + 1) / 4] >> (((base + 1) % 4) * 8)) & 255;
        let b2 = (data[(base + 2) / 4] >> (((base + 2) % 4) * 8)) & 255;
        encoded[cursor] = b0 >> 2;
        encoded[cursor + 1] = ((b0 & 3) << 4) | (b1 >> 4);
        encoded[cursor + 2] = ((b1 & 15) << 2) | (b2 >> 6);
        encoded[cursor + 3] = b2 & 63;
        cursor += 4;
    }
    let mut checksum = 0u32;
    cursor = 0;
    for _ in 0..groups {
        let v0 = encoded[cursor];
        let v1 = encoded[cursor + 1];
        let v2 = encoded[cursor + 2];
        let v3 = encoded[cursor + 3];
        let b0 = (v0 << 2) | (v1 >> 4);
        let b1 = ((v1 & 15) << 4) | (v2 >> 2);
        let b2 = ((v2 & 3) << 6) | v3;
        checksum ^= b0 | (b1 << 8) | (b2 << 16);
        cursor += 4;
    }
    checksum
}

fn case_varint() -> u32 {
    let count = 4_000_000usize;
    let mut encoded = Vec::new();
    let mut rng = Rng::new(23232);
    for _ in 0..count {
        let mut value = rng.next() % 2_000_000;
        while value >= 128 {
            encoded.push((value & 127) | 128);
            value >>= 7;
        }
        encoded.push(value);
    }
    let mut checksum = 0u32;
    let mut decoded = 0u32;
    let mut value = 0u32;
    let mut shift = 0u32;
    for byte in encoded {
        value |= (byte & 127) << shift;
        if byte & 128 == 0 {
            checksum ^= value;
            decoded += 1;
            value = 0;
            shift = 0;
        } else {
            shift += 7;
        }
    }
    checksum ^ decoded
}

fn case_transpose() -> u32 {
    let size = 2048usize;
    let count = size * size;
    let mut source = vec![0u32; count];
    let mut target = vec![0u32; count];
    let mut rng = Rng::new(25252);
    for value in source.iter_mut() {
        *value = rng.next();
    }
    let block = 32usize;
    let mut by = 0usize;
    while by < size {
        let mut bx = 0usize;
        while bx < size {
            let mut y = by;
            while y < by + block && y < size {
                let mut x = bx;
                while x < bx + block && x < size {
                    target[x * size + y] = source[y * size + x];
                    x += 1;
                }
                y += 1;
            }
            bx += block;
        }
        by += block;
    }
    target.iter().fold(0u32, |acc, value| acc ^ value)
}

fn case_prefix_sum() -> u32 {
    let count = 16_000_000usize;
    let mut data = vec![1u32; count];
    let mut sum = 0u32;
    for value in data.iter_mut() {
        sum += *value;
        *value = sum;
    }
    data[count - 1]
}

fn case_histogram() -> u32 {
    let count = 64_000_000usize;
    let mut bins = vec![0u32; 256];
    let mut rng = Rng::new(26262);
    for _ in 0..count {
        let bin = (rng.next() & 255) as usize;
        bins[bin] += 1;
    }
    bins.iter().sum()
}

fn case_bitonic() -> u32 {
    let count = 1usize << 20;
    let mut data = vec![0u32; count];
    let mut rng = Rng::new(27272);
    for value in data.iter_mut() {
        *value = rng.next();
    }
    let mut size = 2usize;
    while size <= count {
        let mut stride = size / 2;
        while stride > 0 {
            for index in 0..count {
                let partner = index ^ stride;
                if partner > index {
                    let ascending = (index & size) == 0;
                    let a = data[index];
                    let b = data[partner];
                    if (ascending && a > b) || (!ascending && a < b) {
                        data[index] = b;
                        data[partner] = a;
                    }
                }
            }
            stride /= 2;
        }
        size *= 2;
    }
    data.iter().fold(0u32, |acc, value| acc ^ value)
}

fn case_floyd() -> u32 {
    let size = 512usize;
    let count = size * size;
    let mut distance = vec![0u32; count];
    for row in 0..size {
        for column in 0..size {
            distance[row * size + column] = if row == column {
                0
            } else {
                (((row * 31 + column * 17) % 100) + 1) as u32
            };
        }
    }
    for through in 0..size {
        for row in 0..size {
            let base = row * size;
            let middle = through * size;
            let row_through = distance[base + through];
            for column in 0..size {
                let candidate = row_through + distance[middle + column];
                let current = distance[base + column];
                if candidate < current {
                    distance[base + column] = candidate;
                }
            }
        }
    }
    distance.iter().fold(0u32, |acc, value| acc ^ value)
}

fn main() -> ExitCode {
    let case = env::var("CASE")
        .ok()
        .and_then(|value| value.parse::<i32>().ok())
        .unwrap_or(0);
    let checksum = match case {
        0 => case_sort(),
        1 => case_matrix(),
        2 => case_bfs(),
        3 => case_dp(),
        4 => case_hash(),
        5 => case_sieve(),
        6 => case_rle(),
        7 => case_crc(),
        8 => case_search(),
        9 => case_mandelbrot(),
        10 => case_radix_sort(),
        11 => case_merge_sort(),
        12 => case_convolution(),
        13 => case_spmv(),
        14 => case_dijkstra(),
        15 => case_bloom(),
        16 => case_union_find(),
        17 => case_binary_heap(),
        18 => case_topological_sort(),
        19 => case_life(),
        20 => case_queens(),
        21 => case_polynomial(),
        22 => case_kmp(),
        23 => case_base64(),
        24 => case_varint(),
        25 => case_transpose(),
        26 => case_prefix_sum(),
        27 => case_histogram(),
        28 => case_bitonic(),
        _ => case_floyd(),
    };
    println!("{checksum}");
    ExitCode::SUCCESS
}
