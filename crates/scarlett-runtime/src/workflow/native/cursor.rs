#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    position: usize,
    length: usize,
}

impl Cursor {
    pub fn new(length: usize) -> Option<Self> {
        (1..=512).contains(&length).then_some(Self {
            position: 0,
            length,
        })
    }

    pub fn next(&self) -> Option<usize> {
        (self.position < self.length).then_some(self.position)
    }

    pub fn acknowledge(&mut self, index: usize) -> bool {
        if self.next() == Some(index) {
            self.position += 1;
            true
        } else {
            false
        }
    }
}
