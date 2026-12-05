//! Growable `i32` collections mirroring the compiled Saqima module.

use std::collections::VecDeque;

/// A growable vector of `i32` values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct I32Vec {
    items: std::vec::Vec<i32>,
}

impl I32Vec {
    /// Create an empty vector.
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn capacity(&self) -> usize {
        self.items.capacity()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn get(&self, index: usize) -> Option<i32> {
        self.items.get(index).copied()
    }

    pub fn set(&mut self, index: usize, value: i32) -> bool {
        match self.items.get_mut(index) {
            Some(slot) => {
                *slot = value;
                true
            }
            None => false,
        }
    }

    pub fn push(&mut self, value: i32) {
        self.items.push(value);
    }

    pub fn pop(&mut self) -> Option<i32> {
        self.items.pop()
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }
}

/// A growable FIFO queue of `i32` values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct I32Queue {
    items: VecDeque<i32>,
}

impl I32Queue {
    /// Create an empty queue.
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn capacity(&self) -> usize {
        self.items.capacity()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn front(&self) -> Option<i32> {
        self.items.front().copied()
    }

    pub fn push(&mut self, value: i32) {
        self.items.push_back(value);
    }

    pub fn pop(&mut self) -> Option<i32> {
        self.items.pop_front()
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }
}

/// A growable bitset.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BitSet {
    words: std::vec::Vec<u64>,
    bits: usize,
}

impl BitSet {
    pub fn new() -> Self {
        Self::default()
    }

    /// One past the highest index ever inserted, or 0 when empty.
    pub fn len(&self) -> usize {
        self.bits
    }

    pub fn is_empty(&self) -> bool {
        self.bits == 0
    }

    pub fn insert(&mut self, index: usize) -> bool {
        if self.contains(index) {
            return false;
        }
        let word_index = index / 64;
        let bit_index = index % 64;
        if self.words.len() <= word_index {
            self.words.resize(word_index + 1, 0);
        }
        self.words[word_index] |= 1u64 << bit_index;
        self.bits = self.bits.max(index + 1);
        true
    }

    pub fn contains(&self, index: usize) -> bool {
        let word_index = index / 64;
        let bit_index = index % 64;
        self.words
            .get(word_index)
            .is_some_and(|word| word & (1u64 << bit_index) != 0)
    }

    /// Clear a bit. Returns true when the bit was set.
    pub fn remove(&mut self, index: usize) -> bool {
        if !self.contains(index) {
            return false;
        }
        let word_index = index / 64;
        let bit_index = index % 64;
        self.words[word_index] &= !(1u64 << bit_index);
        true
    }

    pub fn toggle(&mut self, index: usize) -> bool {
        if self.contains(index) {
            let _ = self.remove(index);
            false
        } else {
            let _ = self.insert(index);
            true
        }
    }

    pub fn count(&self) -> usize {
        self.words
            .iter()
            .map(|word| word.count_ones() as usize)
            .sum()
    }

    pub fn clear(&mut self) {
        self.words.clear();
        self.bits = 0;
    }
}

/// A fixed-capacity FIFO ring buffer of `i32` values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RingBufferI32 {
    values: std::vec::Vec<i32>,
    head: usize,
    length: usize,
    capacity: usize,
}

impl RingBufferI32 {
    pub fn new(capacity: usize) -> Self {
        Self {
            values: std::vec::Vec::new(),
            head: 0,
            length: 0,
            capacity: capacity.max(1),
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn len(&self) -> usize {
        self.length
    }

    pub fn is_empty(&self) -> bool {
        self.length == 0
    }

    pub fn is_full(&self) -> bool {
        self.length == self.capacity
    }

    pub fn push(&mut self, value: i32) -> bool {
        if self.is_full() {
            return false;
        }
        let index = (self.head + self.length) % self.capacity;
        if self.values.len() <= index {
            self.values.resize(index + 1, 0);
        }
        self.values[index] = value;
        self.length += 1;
        true
    }

    pub fn pop(&mut self) -> i32 {
        if self.length == 0 {
            return 0;
        }
        let value = self.values[self.head];
        self.head = (self.head + 1) % self.capacity;
        self.length -= 1;
        value
    }

    pub fn peek(&self) -> i32 {
        if self.length == 0 {
            0
        } else {
            self.values[self.head]
        }
    }

    pub fn clear(&mut self) {
        self.head = 0;
        self.length = 0;
    }
}

/// A least-recently-used cache with `i32` keys and values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LruCacheI32 {
    keys: std::vec::Vec<i32>,
    values: std::vec::Vec<i32>,
    capacity: usize,
}

impl LruCacheI32 {
    pub fn new(capacity: usize) -> Self {
        Self {
            keys: std::vec::Vec::new(),
            values: std::vec::Vec::new(),
            capacity: capacity.max(1),
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn contains(&self, key: i32) -> bool {
        self.keys.contains(&key)
    }

    pub fn peek(&self, key: i32) -> Option<i32> {
        self.keys
            .iter()
            .position(|candidate| *candidate == key)
            .map(|index| self.values[index])
    }

    pub fn get(&mut self, key: i32) -> Option<i32> {
        let index = self.keys.iter().position(|candidate| *candidate == key)?;
        let value = self.values[index];
        self.remove_at(index);
        self.keys.push(key);
        self.values.push(value);
        Some(value)
    }

    pub fn put(&mut self, key: i32, value: i32) {
        if let Some(index) = self.keys.iter().position(|candidate| *candidate == key) {
            self.remove_at(index);
        }
        self.append(key, value);
    }

    pub fn remove(&mut self, key: i32) -> Option<i32> {
        let index = self.keys.iter().position(|candidate| *candidate == key)?;
        let value = self.values[index];
        self.remove_at(index);
        Some(value)
    }

    pub fn clear(&mut self) {
        self.keys.clear();
        self.values.clear();
    }

    fn remove_at(&mut self, index: usize) {
        self.keys.remove(index);
        self.values.remove(index);
    }

    fn append(&mut self, key: i32, value: i32) {
        if self.keys.len() == self.capacity {
            self.remove_at(0);
        }
        self.keys.push(key);
        self.values.push(value);
    }
}

/// A sorted map of `i32` keys and `i32` values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BTreeMapI32 {
    keys: std::vec::Vec<i32>,
    values: std::vec::Vec<i32>,
}

impl BTreeMapI32 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn contains_key(&self, key: i32) -> bool {
        self.keys.binary_search(&key).is_ok()
    }

    pub fn get(&self, key: i32) -> Option<i32> {
        self.keys
            .binary_search(&key)
            .ok()
            .map(|index| self.values[index])
    }

    /// Insert or replace. Returns true when a new key was added.
    pub fn insert(&mut self, key: i32, value: i32) -> bool {
        match self.keys.binary_search(&key) {
            Ok(index) => {
                self.values[index] = value;
                false
            }
            Err(index) => {
                self.keys.insert(index, key);
                self.values.insert(index, value);
                true
            }
        }
    }

    pub fn remove(&mut self, key: i32) -> Option<i32> {
        let index = self.keys.binary_search(&key).ok()?;
        self.keys.remove(index);
        Some(self.values.remove(index))
    }

    pub fn first_key(&self) -> Option<i32> {
        self.keys.first().copied()
    }

    pub fn last_key(&self) -> Option<i32> {
        self.keys.last().copied()
    }

    pub fn key_at(&self, index: usize) -> Option<i32> {
        self.keys.get(index).copied()
    }

    pub fn value_at(&self, index: usize) -> Option<i32> {
        self.values.get(index).copied()
    }

    pub fn clear(&mut self) {
        self.keys.clear();
        self.values.clear();
    }
}

/// A sorted set of `i32` values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BTreeSetI32 {
    entries: BTreeMapI32,
}

impl BTreeSetI32 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains(&self, value: i32) -> bool {
        self.entries.contains_key(value)
    }

    pub fn insert(&mut self, value: i32) -> bool {
        self.entries.insert(value, 1)
    }

    pub fn remove(&mut self, value: i32) -> bool {
        self.entries.remove(value).is_some()
    }

    pub fn first(&self) -> Option<i32> {
        self.entries.first_key()
    }

    pub fn last(&self) -> Option<i32> {
        self.entries.last_key()
    }

    pub fn value_at(&self, index: usize) -> Option<i32> {
        self.entries.key_at(index)
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }
}

/// A growable vector of arbitrary `T` values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vec<T> {
    items: std::vec::Vec<T>,
}

impl<T> Default for Vec<T> {
    fn default() -> Self {
        Self {
            items: std::vec::Vec::new(),
        }
    }
}

impl<T> Vec<T> {
    /// Create an empty vector.
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn capacity(&self) -> usize {
        self.items.capacity()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn push(&mut self, value: T) {
        self.items.push(value);
    }

    pub fn get(&self, index: usize) -> Option<&T> {
        self.items.get(index)
    }

    pub fn get_mut(&mut self, index: usize) -> Option<&mut T> {
        self.items.get_mut(index)
    }

    pub fn set(&mut self, index: usize, value: T) -> bool {
        match self.items.get_mut(index) {
            Some(slot) => {
                *slot = value;
                true
            }
            None => false,
        }
    }

    pub fn pop(&mut self) -> Option<T> {
        self.items.pop()
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    pub fn iter(&self) -> std::slice::Iter<'_, T> {
        self.items.iter()
    }

    pub fn iter_mut(&mut self) -> std::slice::IterMut<'_, T> {
        self.items.iter_mut()
    }
}

impl<T> IntoIterator for Vec<T> {
    type Item = T;
    type IntoIter = std::vec::IntoIter<T>;

    fn into_iter(self) -> Self::IntoIter {
        self.items.into_iter()
    }
}

impl<'a, T> IntoIterator for &'a Vec<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.items.iter()
    }
}

impl<'a, T> IntoIterator for &'a mut Vec<T> {
    type Item = &'a mut T;
    type IntoIter = std::slice::IterMut<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.items.iter_mut()
    }
}

/// A growable FIFO queue of arbitrary `T` values.
///
/// Mirrors the compiled `Queue<T>`: a `Vec` backing store plus a head index.
/// Popping advances the head; once the consumed prefix reaches about half of
/// the backing length, live elements are moved to the front and the vector is
/// truncated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Queue<T> {
    items: std::vec::Vec<T>,
    head: usize,
}

impl<T> Default for Queue<T> {
    fn default() -> Self {
        Self {
            items: std::vec::Vec::new(),
            head: 0,
        }
    }
}

impl<T> Queue<T> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a one-element queue; `sample` supplies the element type.
    pub fn of(sample: T) -> Self {
        let mut queue = Self::new();
        queue.push(sample);
        queue
    }

    pub fn len(&self) -> usize {
        self.items.len() - self.head
    }

    /// Raw backing length including consumed front slots.
    pub fn backing_len(&self) -> usize {
        self.items.len()
    }

    pub fn capacity(&self) -> usize {
        self.items.capacity()
    }

    pub fn is_empty(&self) -> bool {
        self.head >= self.items.len()
    }

    pub fn push(&mut self, value: T) {
        self.items.push(value);
    }

    pub fn front(&self) -> Option<&T> {
        self.items.get(self.head)
    }

    /// Move live elements to the front and reset the head.
    pub fn compact(&mut self) {
        if self.head == 0 {
            return;
        }
        self.items.drain(..self.head);
        self.head = 0;
    }

    pub fn iter(&self) -> std::slice::Iter<'_, T> {
        self.items[self.head..].iter()
    }

    pub fn clear(&mut self) {
        self.items.clear();
        self.head = 0;
    }
}

impl<T: Clone> Queue<T> {
    pub fn try_pop(&mut self) -> Option<T> {
        if self.head >= self.items.len() {
            return None;
        }
        let value = self.items[self.head].clone();
        self.head += 1;
        if self.head >= 2 && self.head * 2 >= self.items.len() {
            self.compact();
        }
        Some(value)
    }
}

impl<T: Clone> Iterator for Queue<T> {
    type Item = T;

    fn next(&mut self) -> Option<T> {
        self.try_pop()
    }
}

impl<'a, T> IntoIterator for &'a Queue<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// A bounded array of `i32` values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct I32Array {
    items: std::vec::Vec<i32>,
    capacity: usize,
}

impl I32Array {
    pub fn new() -> Self {
        Self::with_capacity(8)
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            items: std::vec::Vec::new(),
            capacity: capacity.max(1),
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn is_full(&self) -> bool {
        self.items.len() >= self.capacity
    }

    pub fn push(&mut self, value: i32) -> bool {
        if self.is_full() {
            return false;
        }
        self.items.push(value);
        true
    }

    pub fn get(&self, index: usize) -> Option<i32> {
        self.items.get(index).copied()
    }

    pub fn set(&mut self, index: usize, value: i32) -> bool {
        match self.items.get_mut(index) {
            Some(slot) => {
                *slot = value;
                true
            }
            None => false,
        }
    }

    pub fn pop(&mut self) -> Option<i32> {
        self.items.pop()
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }
}

impl Default for I32Array {
    fn default() -> Self {
        Self::new()
    }
}

/// A growable LIFO stack of `i32` values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct I32Stack {
    items: std::vec::Vec<i32>,
}

impl I32Stack {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn push(&mut self, value: i32) {
        self.items.push(value);
    }

    pub fn pop(&mut self) -> Option<i32> {
        self.items.pop()
    }

    pub fn peek(&self) -> Option<i32> {
        self.items.last().copied()
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }
}

/// A growable double-ended queue of `i32` values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct I32Deque {
    items: VecDeque<i32>,
}

impl I32Deque {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn push_back(&mut self, value: i32) {
        self.items.push_back(value);
    }

    pub fn push_front(&mut self, value: i32) {
        self.items.push_front(value);
    }

    pub fn pop_front(&mut self) -> Option<i32> {
        self.items.pop_front()
    }

    pub fn pop_back(&mut self) -> Option<i32> {
        self.items.pop_back()
    }

    pub fn front(&self) -> Option<i32> {
        self.items.front().copied()
    }

    pub fn back(&self) -> Option<i32> {
        self.items.back().copied()
    }

    pub fn get(&self, index: usize) -> Option<i32> {
        self.items.get(index).copied()
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }
}

/// A max-heap of `i32` values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct I32Heap {
    items: std::vec::Vec<i32>,
}

impl I32Heap {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn peek(&self) -> Option<i32> {
        self.items.last().copied()
    }

    pub fn push(&mut self, value: i32) {
        self.items.push(value);
        self.items.sort_unstable();
    }

    pub fn pop(&mut self) -> Option<i32> {
        self.items.pop()
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }
}

/// A set of `i32` values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HashSetI32 {
    items: std::collections::BTreeSet<i32>,
}

impl HashSetI32 {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn contains(&self, value: i32) -> bool {
        self.items.contains(&value)
    }

    pub fn insert(&mut self, value: i32) -> bool {
        self.items.insert(value)
    }

    pub fn remove(&mut self, value: i32) -> bool {
        self.items.remove(&value)
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vectors_grow_set_pop_and_clear() {
        let mut vector = I32Vec::new();
        assert!(vector.is_empty());
        for index in 0..40 {
            vector.push(index * 3);
        }
        assert_eq!(vector.len(), 40);
        assert!(vector.capacity() >= 40);
        assert_eq!(vector.get(0), Some(0));
        assert_eq!(vector.get(20), Some(60));
        assert_eq!(vector.get(39), Some(117));
        assert!(vector.set(20, 777));
        assert!(!vector.set(40, 1));
        assert_eq!(vector.get(20), Some(777));
        assert_eq!(vector.pop(), Some(117));
        assert_eq!(vector.len(), 39);
        vector.clear();
        assert!(vector.is_empty());
    }

    #[test]
    fn queues_preserve_order_across_growth() {
        let mut queue = I32Queue::new();
        for value in 0..10 {
            queue.push(value);
        }
        assert_eq!(queue.len(), 10);
        assert_eq!(queue.front(), Some(0));
        assert_eq!(queue.pop(), Some(0));
        assert_eq!(queue.pop(), Some(1));
        assert_eq!(queue.len(), 8);
        queue.push(10);
        assert_eq!(queue.pop(), Some(2));
        queue.clear();
        assert!(queue.is_empty());
        assert_eq!(queue.pop(), None);
    }
}

#[cfg(test)]
mod generic_vec_tests {
    use super::Vec;

    #[test]
    fn generic_vectors_grow_get_set_pop_and_iterate() {
        let mut values: Vec<i32> = Vec::new();
        for value in 0..20 {
            values.push(value * 2);
        }
        assert_eq!(values.len(), 20);
        assert!(values.capacity() >= 20);
        assert_eq!(values.get(0), Some(&0));
        assert_eq!(values.get(19), Some(&38));
        assert!(values.set(5, 99));
        assert!(!values.set(20, 1));
        assert_eq!(values.get(5), Some(&99));
        assert_eq!(values.pop(), Some(38));
        let sum: i32 = values.iter().sum();
        assert_eq!(sum, 431);
        values.clear();
        assert!(values.is_empty());
    }

    #[test]
    fn generic_vectors_support_borrowed_iteration() {
        let mut values: Vec<&str> = Vec::new();
        values.push("a");
        values.push("b");
        let mut joined = String::new();
        for value in &values {
            joined.push_str(value);
        }
        assert_eq!(joined, "ab");
        let collected: std::vec::Vec<&str> = values.iter().copied().collect();
        assert_eq!(collected, std::vec!["a", "b"]);
    }
}

#[cfg(test)]
mod extended_collection_tests {
    use super::*;

    #[test]
    fn arrays_stacks_deques_heaps_and_sets_work() {
        let mut array = I32Array::new();
        assert!(array.push(1));
        assert!(array.push(2));
        assert_eq!(array.get(1), Some(2));
        assert!(array.set(1, 9));
        assert_eq!(array.pop(), Some(9));

        let mut stack = I32Stack::new();
        stack.push(4);
        stack.push(5);
        assert_eq!(stack.peek(), Some(5));
        assert_eq!(stack.pop(), Some(5));
        assert_eq!(stack.pop(), Some(4));

        let mut deque = I32Deque::new();
        deque.push_back(2);
        deque.push_back(3);
        deque.push_front(1);
        assert_eq!(deque.front(), Some(1));
        assert_eq!(deque.back(), Some(3));
        assert_eq!(deque.pop_front(), Some(1));
        assert_eq!(deque.pop_back(), Some(3));

        let mut heap = I32Heap::new();
        for value in [3, 9, 1, 7] {
            heap.push(value);
        }
        assert_eq!(heap.peek(), Some(9));
        assert_eq!(heap.pop(), Some(9));
        assert_eq!(heap.pop(), Some(7));

        let mut set = HashSetI32::new();
        assert!(set.insert(11));
        assert!(!set.insert(11));
        assert!(set.contains(11));
        assert!(set.remove(11));
        assert!(set.is_empty());
    }
}

#[cfg(test)]
mod queue_tests {
    use super::{Queue, Vec};

    #[test]
    fn queue_iterators_preserve_fifo_order() {
        let mut queue = Queue::of(1);
        queue.push(2);
        queue.push(3);
        let seen: std::vec::Vec<i32> = queue.iter().copied().collect();
        assert_eq!(seen, std::vec![1, 2, 3]);
        assert_eq!(queue.len(), 3);
        assert_eq!(queue.front(), Some(&1));
        assert_eq!(queue.next(), Some(1));
        assert_eq!(queue.next(), Some(2));
        assert_eq!(queue.next(), Some(3));
        assert_eq!(queue.next(), None);
        assert!(queue.is_empty());
    }

    #[test]
    fn queue_can_be_drained_by_iteration() {
        let mut queue = Queue::of(10);
        queue.push(11);
        let mut sum = 0;
        for value in queue.by_ref() {
            sum += value;
        }
        assert_eq!(sum, 21);
        assert!(queue.is_empty());
    }

    #[test]
    fn iterators_map_and_filter_like_the_compiled_pipeline() {
        let mut values: Vec<i32> = Vec::new();
        for value in 1..=5 {
            values.push(value);
        }
        let mapped: i32 = values.iter().map(|value| value * 2).sum();
        assert_eq!(mapped, 30);
        let filtered: i32 = values.iter().filter(|value| **value % 2 == 0).sum();
        assert_eq!(filtered, 6);
        let chained: i32 = values
            .iter()
            .filter(|value| **value % 2 == 1)
            .map(|value| value * 2)
            .sum();
        assert_eq!(chained, 18);
        let four_stage: i32 = values
            .iter()
            .filter(|value| **value % 2 == 0)
            .map(|value| value * 2)
            .filter(|value| *value < 10)
            .map(|value| value + 1)
            .sum();
        assert_eq!(four_stage, 14);
        let direct: std::vec::Vec<i32> = values.iter().map(|value| value * 2).take(2).collect();
        assert_eq!(direct, std::vec![2, 4]);
    }

    #[test]
    fn queue_iterators_map_and_filter() {
        let mut queue = Queue::of(1);
        queue.push(2);
        queue.push(3);
        queue.push(4);
        let mapped: i32 = queue.iter().map(|value| value * 2).sum();
        assert_eq!(mapped, 20);
        let filtered: i32 = queue.iter().filter(|value| **value % 2 == 0).sum();
        assert_eq!(filtered, 6);
    }

    #[test]
    fn queue_compacts_the_consumed_front() {
        let mut queue = Queue::of(0);
        for value in 1..64 {
            queue.push(value);
        }
        let initial_backing = queue.backing_len();
        assert_eq!(initial_backing, 64);
        let mut expected = 0;
        for _ in 0..48 {
            assert_eq!(queue.try_pop(), Some(expected));
            expected += 1;
        }
        let compacted = queue.backing_len();
        assert_eq!(queue.len(), 16);
        assert!(compacted <= 32, "backing len {compacted} is not bounded");
        assert!(compacted < initial_backing);
        for _ in 0..16 {
            assert_eq!(queue.try_pop(), Some(expected));
            expected += 1;
        }
        assert!(queue.is_empty());
        assert_eq!(queue.backing_len(), 0);
    }

    #[test]
    fn vec_iterator_reports_none_after_the_end() {
        let mut values: Vec<i32> = Vec::new();
        values.push(7);
        values.push(8);
        let mut iter = values.iter();
        assert_eq!(iter.next(), Some(&7));
        assert_eq!(iter.next(), Some(&8));
        assert_eq!(iter.next(), None);
    }
}
