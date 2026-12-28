//! Текст уже принадлежит Slint. Для поиска и перемотки остаются только
//! временные границы. Включительный конец важен на стыке двух строк.

#[derive(Default)]
pub(super) struct Timing {
    ranges: Box<[(f32, f32)]>,
    ordered: bool,
}

impl Timing {
    pub fn new(lines: impl Iterator<Item = (f32, Option<f32>)>) -> Self {
        let ranges: Box<[_]> = lines.map(|(from, to)| (from, to.unwrap_or(f32::INFINITY))).collect();
        let ordered = ranges.windows(2).all(|pair| pair[0].0 <= pair[1].0 && pair[0].1 <= pair[1].1);
        Self { ranges, ordered }
    }

    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    pub fn start(&self, index: usize) -> Option<f32> {
        self.ranges.get(index).map(|p| p.0)
    }

    pub fn end(&self) -> Option<f32> {
        self.ranges.last().map(|p| p.1)
    }

    pub fn active(&self, pos: f32) -> Option<usize> {
        let contains = |&(from, to): &(f32, f32)| from <= pos && pos <= to;
        if !self.ordered {
            // Встречаются тексты с нарушенным порядком. Как и прежде, при
            // наложении нескольких строк побеждает первая из подходящих.
            return self.ranges.iter().position(contains);
        }
        let at = self.ranges.partition_point(|&(_, end)| end < pos);
        self.ranges.get(at).is_some_and(contains).then_some(at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_boundary_and_gaps() {
        let timing = Timing::new([(1., Some(2.)), (2., Some(4.)), (6., None)].into_iter());
        assert_eq!(timing.active(2.), Some(0));
        assert_eq!(timing.active(2.01), Some(1));
        assert_eq!(timing.active(5.), None);
        assert_eq!(timing.active(700.), Some(2));
        assert_eq!(timing.start(1), Some(2.));
        assert_eq!(timing.end(), Some(f32::INFINITY));
    }

    #[test]
    fn matches_first_line_even_after_seek() {
        for lines in [
            vec![],
            vec![(3., None), (6., Some(8.))],
            vec![(8., Some(10.)), (4., Some(5.)), (6., None)],
            vec![(1., Some(4.)), (2., Some(3.)), (7., Some(10.))],
            vec![(0., Some(1.)), (1., Some(1.)), (2., Some(3.))],
            vec![(0., Some(f32::NAN)), (1., None)],
            (0..1000).map(|i| (i as f32, Some(i as f32 + 1.))).collect(),
        ] {
            let timing = Timing::new(lines.iter().copied());
            assert_eq!(timing.is_empty(), lines.is_empty());
            for i in (0..4100).rev() {
                let pos = i as f32 / 4. - 1.;
                let linear = lines.iter().position(|&(start, end)| pos >= start && end.is_none_or(|t| t >= pos));
                assert_eq!(timing.active(pos), linear);
            }
        }
    }
}
