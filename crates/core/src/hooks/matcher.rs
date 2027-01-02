//! Small ASCII regular expressions for tool identifiers. Thompson-style state
//! sets, no backtracking. The locked core has no regex dependency.
use super::invalid;
use std::io;

#[derive(Clone, Copy)]
enum Test {
    Empty,
    Start,
    End,
    Bytes(u128),
}

#[derive(Default)]
pub(super) struct Matcher {
    edges: Vec<Vec<(Test, usize)>>,
}

impl Matcher {
    fn node(&mut self) -> usize {
        self.edges.push(Vec::new());
        self.edges.len() - 1
    }

    pub fn compile(pattern: &str) -> io::Result<Self> {
        if !pattern.is_ascii() || pattern.is_empty() || pattern.len() > 256 {
            return Err(invalid());
        }
        let mut graph = Self::default();
        let start = graph.node();
        let end = graph.node();
        let mut parser = Parser {
            rest: pattern.as_bytes(),
            graph: &mut graph,
        };
        parser.expression(start, end, 0)?;
        if !parser.rest.is_empty() {
            return Err(invalid());
        }
        Ok(graph)
    }

    pub fn matches(&self, name: &str) -> bool {
        let mut seen = vec![false; self.edges.len()];
        let mut active = Vec::new();
        let mut next = Vec::new();
        for pos in 0..=name.len() {
            active.push(0); // unanchored search
            seen.fill(false);
            while let Some(state) = active.pop() {
                if state == 1 {
                    return true;
                }
                if seen[state] {
                    continue;
                }
                seen[state] = true;
                for &(test, to) in &self.edges[state] {
                    match test {
                        Test::Empty => active.push(to),
                        Test::Start if pos == 0 => active.push(to),
                        Test::End if pos == name.len() => active.push(to),
                        Test::Bytes(set)
                            if name
                                .as_bytes()
                                .get(pos)
                                .is_some_and(|&b| b.is_ascii() && set & bit(b) != 0) =>
                        {
                            next.push(to)
                        }
                        _ => {}
                    }
                }
            }
            std::mem::swap(&mut active, &mut next);
        }
        false
    }
}

fn bit(b: u8) -> u128 {
    1_u128 << b
}

fn range(start: u8, end: u8) -> u128 {
    (start..=end).fold(0, |set, b| set | bit(b))
}

struct Parser<'a> {
    rest: &'a [u8],
    graph: &'a mut Matcher,
}

impl Parser<'_> {
    fn take(&mut self) -> io::Result<u8> {
        let (&b, rest) = self.rest.split_first().ok_or_else(invalid)?;
        self.rest = rest;
        Ok(b)
    }

    fn eat(&mut self, b: u8) -> bool {
        self.rest.strip_prefix(&[b]).is_some_and(|rest| {
            self.rest = rest;
            true
        })
    }

    fn class(&mut self) -> io::Result<u128> {
        let invert = self.eat(b'^');
        let mut set = 0;
        while !self.eat(b']') {
            self.eat(b'\\');
            let b = self.take()?;
            if !self.rest.starts_with(b"-]") && self.eat(b'-') {
                let end = self.take()?;
                if end < b {
                    return Err(invalid());
                }
                set |= range(b, end);
            } else {
                set |= bit(b);
            }
        }
        if set == 0 {
            return Err(invalid());
        }
        Ok(if invert { !set } else { set })
    }

    fn expression(&mut self, start: usize, end: usize, depth: usize) -> io::Result<()> {
        if depth > 16 {
            return Err(invalid());
        }
        loop {
            let mut cursor = start;
            while !matches!(self.rest.first(), None | Some(b')' | b'|')) {
                let from = self.graph.node();
                let to = self.graph.node();
                self.graph.edges[cursor].push((Test::Empty, from));
                let test = match self.take()? {
                    b'(' => {
                        if let Some(rest) = self.rest.strip_prefix(b"?:") {
                            self.rest = rest;
                        }
                        self.expression(from, to, depth + 1)?;
                        if !self.eat(b')') {
                            return Err(invalid());
                        }
                        None
                    }
                    b'[' => Some(Test::Bytes(self.class()?)),
                    b'.' => Some(Test::Bytes(u128::MAX)),
                    b'^' => Some(Test::Start),
                    b'$' => Some(Test::End),
                    b'\\' => Some(Test::Bytes(match self.take()? {
                        b'd' => range(b'0', b'9'),
                        b'w' => {
                            range(b'a', b'z') | range(b'A', b'Z') | range(b'0', b'9') | bit(b'_')
                        }
                        b if !b.is_ascii_alphanumeric() => bit(b),
                        _ => return Err(invalid()),
                    })),
                    b'*' | b'+' | b'?' | b'{' | b'}' | b']' => return Err(invalid()),
                    b => Some(Test::Bytes(bit(b))),
                };
                if let Some(test) = test {
                    self.graph.edges[from].push((test, to));
                }
                if matches!(self.rest.first(), Some(b'?' | b'*' | b'+')) {
                    if matches!(test, Some(Test::Start | Test::End)) {
                        return Err(invalid());
                    }
                    let repeat = self.take()?;
                    if repeat != b'+' {
                        self.graph.edges[from].push((Test::Empty, to));
                    }
                    if repeat != b'?' {
                        self.graph.edges[to].push((Test::Empty, from));
                    }
                }
                cursor = to;
            }
            if cursor == start {
                return Err(invalid());
            }
            self.graph.edges[cursor].push((Test::Empty, end));
            if !self.eat(b'|') {
                return Ok(());
            }
        }
    }
}
