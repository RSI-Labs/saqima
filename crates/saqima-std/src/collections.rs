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

/// A growable FIFO queue of arbitrary `T` values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Queue<T> {
    items: VecDeque<T>,
}

impl<T> Default for Queue<T> {
    fn default() -> Self {
        Self {
            items: VecDeque::new(),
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
        self.items.len()
    }

    pub fn capacity(&self) -> usize {
        self.items.capacity()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn push(&mut self, value: T) {
        self.items.push_back(value);
    }

    pub fn front(&self) -> Option<&T> {
        self.items.front()
    }

    pub fn try_pop(&mut self) -> Option<T> {
        self.items.pop_front()
    }

    pub fn iter(&self) -> std::collections::vec_deque::Iter<'_, T> {
        self.items.iter()
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }
}

impl<T> Iterator for Queue<T> {
    type Item = T;

    fn next(&mut self) -> Option<T> {
        self.try_pop()
    }
}

impl<'a, T> IntoIterator for &'a Queue<T> {
    type Item = &'a T;
    type IntoIter = std::collections::vec_deque::Iter<'a, T>;

    fn into_iter(self) -> Self::IntoIter {
        self.items.iter()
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
