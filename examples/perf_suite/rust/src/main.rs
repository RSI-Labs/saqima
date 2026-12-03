//! Rust counterparts for the ten Saqima workloads in
//! `examples/perf_suite/main.sqi`. Select with `CASE=0..9`.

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
        _ => case_mandelbrot(),
    };
    println!("{checksum}");
    ExitCode::SUCCESS
}
