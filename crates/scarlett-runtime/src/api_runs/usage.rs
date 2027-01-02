use serde_json::{Value, json};

#[derive(Clone, Copy, Default)]
struct Sum {
    value: Option<i64>,
    observed: bool,
}

impl Sum {
    fn add(&mut self, value: Option<i64>) {
        self.add_sum(Self {
            value,
            observed: true,
        });
    }

    fn add_sum(&mut self, other: Self) {
        if !other.observed {
            return;
        }
        self.value = if !self.observed {
            other.value
        } else {
            match (self.value, other.value) {
                (Some(left), Some(right)) => Some(left.saturating_add(right)),
                _ => None,
            }
        };
        self.observed = true;
    }

    fn value(self) -> Option<i64> {
        if self.observed { self.value } else { Some(0) }
    }
}

#[derive(Clone, Default)]
pub struct UsageTotals {
    input: Sum,
    output: Sum,
    reasoning: Sum,
    cached: Sum,
    cache_write: Sum,
    long_cache_write: Sum,
    cost: Sum,
}

impl UsageTotals {
    pub fn receipt(tokens: [Option<i64>; 6], cost: Option<i64>) -> Self {
        let [input, output, reasoning, cached, cache_write, long_cache_write] = tokens;
        let mut totals = Self::default();
        totals.input.add(input);
        totals.output.add(output);
        totals.reasoning.add(reasoning);
        totals.cached.add(cached);
        totals.cache_write.add(cache_write);
        totals.long_cache_write.add(long_cache_write);
        let free = [input, output, reasoning, cached, cache_write]
            .into_iter()
            .all(|count| count == Some(0));
        if cost.is_some() || !free {
            totals.cost.add(cost);
        }
        totals
    }

    pub fn add_totals(&mut self, source: &Self) {
        self.input.add_sum(source.input);
        self.output.add_sum(source.output);
        self.reasoning.add_sum(source.reasoning);
        self.cached.add_sum(source.cached);
        self.cache_write.add_sum(source.cache_write);
        self.long_cache_write.add_sum(source.long_cache_write);
        self.cost.add_sum(source.cost);
    }

    pub fn usage(&self) -> Value {
        let mut usage = json!({"tokens": {
            "input": self.input.value(),
            "output": self.output.value(),
            "reasoning": self.reasoning.value(),
            "cache_read": self.cached.value(),
            "cache_write": self.cache_write.value(),
            "long_cache_write": self.long_cache_write.value()
        }});
        if self.cost.observed
            && let Some(cost) = self.cost.value
        {
            usage["cost"] = json!({"usd_micros": cost, "source": "provider"});
        }
        usage
    }
}
