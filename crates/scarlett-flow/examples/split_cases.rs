use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const MAX_LINE: usize = 4 * 1024 * 1024;
const MAX_CASES: usize = 2_000_000;
const KINDS: [&str; 6] = ["run", "expr", "validation", "yaml", "splice", "fanout"];

#[derive(Clone)]
struct Case {
    id: String,
    family: String,
    kind: String,
    offset: u64,
    length: u32,
    input_hash: [u8; 32],
    expected_hash: [u8; 32],
}

fn invalid(line: usize, message: impl Into<String>) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("line {line}: {}", message.into()),
    )
}

fn canonical_hash(mut value: Value) -> [u8; 32] {
    value.sort_all_objects();
    let bytes = serde_json::to_vec(&value).unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher.finalize().into()
}

fn text_field(object: &Map<String, Value>, name: &str, line: usize) -> io::Result<String> {
    match object.get(name) {
        Some(Value::String(value)) if !value.is_empty() => Ok(value.to_owned()),
        Some(Value::String(_)) => Err(invalid(line, format!("{name} must not be empty"))),
        _ => Err(invalid(line, format!("{name} must be a string"))),
    }
}

fn read_cases(path: &Path, dedupe: bool) -> io::Result<Vec<Case>> {
    let file = File::open(path)?;
    let mut reader = BufReader::new(file);
    let mut cases = Vec::new();
    let mut offset = 0u64;
    let mut line = Vec::with_capacity(MAX_LINE + 1);
    let mut line_number = 0usize;
    loop {
        line.clear();
        let start = offset;
        let mut bytes = 0usize;
        let terminated = loop {
            let chunk = reader.fill_buf()?;
            if chunk.is_empty() {
                break false;
            }
            let room = MAX_LINE + 1 - bytes;
            let take = room.min(chunk.len());
            let part = &chunk[..take];
            if let Some(position) = part.iter().position(|byte| *byte == b'\n') {
                line.extend_from_slice(&part[..position]);
                let consumed = position + 1;
                reader.consume(consumed);
                offset += consumed as u64;
                break true;
            }
            line.extend_from_slice(part);
            reader.consume(take);
            offset += take as u64;
            bytes += take;
            if bytes > MAX_LINE {
                return Err(invalid(line_number + 1, "case exceeds size limit"));
            }
        };
        if !terminated && line.is_empty() {
            break;
        }
        line_number += 1;
        if line.len() > MAX_LINE {
            return Err(invalid(line_number, "case exceeds size limit"));
        }
        if line.is_empty() || line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let text =
            std::str::from_utf8(&line).map_err(|_| invalid(line_number, "input is not UTF-8"))?;
        let value: Value =
            serde_json::from_str(text).map_err(|e| invalid(line_number, e.to_string()))?;
        let mut object = match value {
            Value::Object(object) => object,
            _ => return Err(invalid(line_number, "case must be an object")),
        };
        let id = text_field(&object, "id", line_number)?;
        if cases.iter().any(|case: &Case| case.id == id) {
            return Err(invalid(line_number, format!("duplicate id {id}")));
        }
        let family = text_field(&object, "family", line_number)?;
        let kind = text_field(&object, "kind", line_number)?;
        if !KINDS.contains(&kind.as_str()) {
            return Err(invalid(line_number, format!("unknown kind {kind}")));
        }
        let input = object
            .remove("input")
            .ok_or_else(|| invalid(line_number, "missing input"))?;
        let expected = object
            .remove("expected")
            .ok_or_else(|| invalid(line_number, "missing expected"))?;
        if cases.len() == MAX_CASES {
            return Err(invalid(line_number, "too many cases"));
        }
        cases.push(Case {
            id,
            family,
            kind,
            offset: start,
            length: (offset - start) as u32,
            input_hash: canonical_hash(input),
            expected_hash: canonical_hash(expected),
        });
    }
    if dedupe {
        let mut family_ids = BTreeMap::<String, usize>::new();
        for case in &cases {
            let next = family_ids.len();
            family_ids.entry(case.family.to_string()).or_insert(next);
        }
        let mut parent: Vec<usize> = (0..family_ids.len()).collect();
        fn root(parent: &mut [usize], mut index: usize) -> usize {
            while parent[index] != index {
                parent[index] = parent[parent[index]];
                index = parent[index];
            }
            index
        }
        let mut seen = BTreeMap::<(String, [u8; 32]), ([u8; 32], usize)>::new();
        let mut keep = vec![true; cases.len()];
        for (index, case) in cases.iter().enumerate() {
            let family = family_ids[&case.family];
            let key = (case.kind.to_string(), case.input_hash);
            if let Some((expected, first_family)) = seen.get(&key).copied() {
                if expected != case.expected_hash {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "dedupe conflict by kind",
                    ));
                }
                let left = root(&mut parent, family);
                let right = root(&mut parent, first_family);
                if left != right {
                    parent[left] = right;
                }
                keep[index] = false;
            } else {
                seen.insert(key, (case.expected_hash, family));
            }
        }
        let mut deduped = Vec::new();
        for (index, mut case) in cases.into_iter().enumerate() {
            if keep[index] {
                let family = family_ids[&case.family];
                case.family = family_ids
                    .iter()
                    .find(|(_, id)| **id == root(&mut parent, family))
                    .map(|(name, _)| (*name).to_owned())
                    .unwrap_or(case.family);
                deduped.push(case);
            }
        }
        cases = deduped;
    }
    if cases.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "corpus is empty",
        ));
    }
    Ok(cases)
}

#[derive(Default)]
struct Family {
    cases: Vec<usize>,
    kinds: [usize; 6],
}

fn kind_index(kind: &str) -> usize {
    KINDS.iter().position(|item| *item == kind).unwrap_or(0)
}

fn split(cases: &[Case]) -> (BTreeSet<usize>, BTreeSet<usize>) {
    let mut families = BTreeMap::<String, Family>::new();
    for (index, case) in cases.iter().enumerate() {
        let family = families.entry(case.family.to_string()).or_default();
        family.cases.push(index);
        family.kinds[kind_index(&case.kind)] += 1;
    }
    let total = cases.len();
    let target = total / 2;
    let mut target_kinds = [0usize; 6];
    for case in cases {
        target_kinds[kind_index(&case.kind)] += 1;
    }
    for value in &mut target_kinds {
        *value /= 2;
    }
    let mut ordered: Vec<_> = families.into_iter().collect();
    ordered.sort_by(|(left_name, left), (right_name, right)| {
        right
            .cases
            .len()
            .cmp(&left.cases.len())
            .then_with(|| left_name.cmp(right_name))
    });
    let mut shared = BTreeSet::new();
    let mut count = 0usize;
    let mut kinds = [0usize; 6];
    for (_, family) in &ordered {
        let candidate_count = count + family.cases.len();
        let candidate_kinds = std::array::from_fn(|i| kinds[i] + family.kinds[i]);
        let current_cost = score(count, &kinds, target, &target_kinds, total);
        let candidate_cost = score(
            candidate_count,
            &candidate_kinds,
            target,
            &target_kinds,
            total,
        );
        if candidate_cost <= current_cost {
            count = candidate_count;
            kinds = candidate_kinds;
            shared.extend(family.cases.iter().copied());
        }
    }
    let mut current_score = score(count, &kinds, target, &target_kinds, total);
    for (_, family) in &ordered {
        let selected = family.cases.iter().all(|index| shared.contains(index));
        let candidate_count = if selected {
            count.saturating_sub(family.cases.len())
        } else {
            count + family.cases.len()
        };
        if candidate_count == 0 || candidate_count == cases.len() {
            continue;
        }
        let mut candidate_kinds = kinds;
        for (index, amount) in candidate_kinds.iter_mut().enumerate() {
            if selected {
                *amount = amount.saturating_sub(family.kinds[index]);
            } else {
                *amount += family.kinds[index];
            }
        }
        let candidate_score = score(
            candidate_count,
            &candidate_kinds,
            target,
            &target_kinds,
            total,
        );
        if candidate_score < current_score {
            if selected {
                for index in &family.cases {
                    shared.remove(index);
                }
            } else {
                shared.extend(family.cases.iter().copied());
            }
            count = candidate_count;
            kinds = candidate_kinds;
            current_score = candidate_score;
        }
    }
    if shared.len() == cases.len() {
        let mut families: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (index, case) in cases.iter().enumerate() {
            families.entry(&case.family).or_default().push(index);
        }
        if let Some((_, indexes)) =
            families
                .into_iter()
                .min_by(|(left_name, left), (right_name, right)| {
                    left.len()
                        .cmp(&right.len())
                        .then_with(|| left_name.cmp(right_name))
                })
        {
            for index in indexes {
                shared.remove(&index);
            }
        }
    }
    let hidden = (0..cases.len())
        .filter(|index| !shared.contains(index))
        .collect();
    (shared, hidden)
}

fn score(
    count: usize,
    kinds: &[usize; 6],
    target: usize,
    target_kinds: &[usize; 6],
    total: usize,
) -> u128 {
    let count_delta = count.abs_diff(target) as u128;
    let mut value = count_delta * count_delta;
    for (actual, wanted) in kinds.iter().zip(target_kinds) {
        let delta = actual.abs_diff(*wanted) as u128;
        value += delta * delta * 100;
    }
    if count > total {
        value += 1_000_000_000;
    }
    value
}

fn write_atomic(
    path: &Path,
    source: &Path,
    cases: &[Case],
    indexes: &BTreeSet<usize>,
) -> io::Result<()> {
    if path.exists() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("refusing to overwrite {}", path.display()),
        ));
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("cases");
    let temp = parent.join(format!(".{name}.{}.tmp", std::process::id()));
    let result = (|| {
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        let mut output = BufWriter::new(file);
        let mut input = File::open(source)?;
        let mut ordered: Vec<usize> = indexes.iter().copied().collect();
        ordered.sort_by(|left, right| cases[*left].id.cmp(&cases[*right].id));
        for index in ordered {
            let case = &cases[index];
            input.seek(SeekFrom::Start(case.offset))?;
            let mut limited = (&mut input).take(case.length as u64);
            io::copy(&mut limited, &mut output)?;
            if case.length > 0 {
                input.seek(SeekFrom::Start(case.offset + case.length as u64 - 1))?;
                let mut last = [0u8; 1];
                input.read_exact(&mut last)?;
                if last[0] != b'\n' {
                    output.write_all(b"\n")?;
                }
            }
        }
        output.flush()?;
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn usage() -> &'static str {
    "usage: split_cases [--dedupe-exact] <reference.jsonl> <shared.jsonl> <hidden.jsonl>"
}

fn canonical_parent(path: &Path) -> io::Result<PathBuf> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::canonicalize(parent)
}

fn run(args: &[String]) -> io::Result<()> {
    let dedupe = args.len() == 5 && args[1] == "--dedupe-exact";
    if args.len() != 4 && !dedupe {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, usage()));
    }
    let input_arg = if dedupe { 2 } else { 1 };
    let input = PathBuf::from(&args[input_arg]);
    let shared_path = PathBuf::from(&args[input_arg + 1]);
    let hidden_path = PathBuf::from(&args[input_arg + 2]);
    if shared_path == hidden_path {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "outputs must differ",
        ));
    }
    let checkout = env::current_dir()?.canonicalize()?;
    let hidden_parent = canonical_parent(&hidden_path)?;
    if hidden_parent.starts_with(&checkout) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "hidden output must be outside the checkout",
        ));
    }
    let cases = read_cases(&input, dedupe)?;
    let (shared, hidden) = split(&cases);
    if shared.is_empty() || hidden.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "corpus cannot produce two non-empty family partitions",
        ));
    }
    write_atomic(&shared_path, &input, &cases, &shared)?;
    if let Err(error) = write_atomic(&hidden_path, &input, &cases, &hidden) {
        let _ = fs::remove_file(&shared_path);
        return Err(error);
    }
    Ok(())
}

fn main() {
    if let Err(error) = run(&env::args().collect::<Vec<_>>()) {
        eprintln!("split_cases: {error}");
        std::process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case(id: &str, family: &str, kind: &str) -> Case {
        Case {
            id: id.into(),
            family: family.into(),
            kind: kind.into(),
            offset: 0,
            length: 0,
            input_hash: [0; 32],
            expected_hash: [0; 32],
        }
    }

    #[test]
    fn families_never_cross_outputs() {
        let cases = vec![
            case("a1", "a", "expr"),
            case("a2", "a", "run"),
            case("b1", "b", "yaml"),
            case("c1", "c", "splice"),
        ];
        let (shared, hidden) = split(&cases);
        assert!(shared.is_disjoint(&hidden));
        for family in ["a", "b", "c"] {
            let members: Vec<_> = cases
                .iter()
                .enumerate()
                .filter(|(_, item)| item.family == family)
                .map(|(i, _)| i)
                .collect();
            assert!(
                members.iter().all(|i| shared.contains(i))
                    || members.iter().all(|i| hidden.contains(i))
            );
        }
    }

    #[test]
    fn rejects_malformed_duplicate_and_unknown_kind() {
        let dir = std::env::temp_dir().join(format!("split_cases_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("corpus.jsonl");
        let write = |content: &str| fs::write(&path, content).unwrap();
        write("{\"id\":\"a\",\"family\":\"f\",\"kind\":\"fanout\",\"input\":{},\"expected\":{}}\n");
        assert_eq!(read_cases(&path, false).unwrap().len(), 1);
        write("not json\n");
        assert!(read_cases(&path, false).is_err());
        write(
            "{\"id\":\"a\",\"family\":\"f\",\"kind\":\"expr\",\"input\":{},\"expected\":{}}\n{\"id\":\"a\",\"family\":\"g\",\"kind\":\"expr\",\"input\":{},\"expected\":{}}\n",
        );
        assert!(read_cases(&path, false).is_err());
        write(
            "{\"id\":\"a\",\"family\":\"f\",\"kind\":\"unknown\",\"input\":{},\"expected\":{}}\n",
        );
        assert!(read_cases(&path, false).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn balancing_is_deterministic() {
        let cases = vec![
            case("a", "a", "expr"),
            case("b", "b", "expr"),
            case("c", "c", "yaml"),
            case("d", "d", "yaml"),
        ];
        assert_eq!(split(&cases).0, split(&cases).0);
    }

    #[test]
    fn output_copies_raw_rows_and_terminates_last_row() {
        let dir = std::env::temp_dir().join(format!("split_cases_raw_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let input = dir.join("input.jsonl");
        let first = b"{\"id\":\"z\",\"family\":\"z\",\"kind\":\"expr\",\"input\":1e+02,\"expected\":null}\n";
        let second =
            b"{\"id\":\"a\",\"family\":\"a\",\"kind\":\"expr\",\"input\":0,\"expected\":null}";
        let mut raw = first.to_vec();
        raw.extend_from_slice(second);
        fs::write(&input, raw).unwrap();
        let cases = read_cases(&input, false).unwrap();
        let indexes = (0..cases.len()).collect::<BTreeSet<_>>();
        let output = dir.join("output.jsonl");
        write_atomic(&output, &input, &cases, &indexes).unwrap();
        let result = fs::read(&output).unwrap();
        let mut expected = second.to_vec();
        expected.push(b'\n');
        expected.extend_from_slice(first);
        assert_eq!(result, expected);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dedupe_keeps_first_raw_row_and_merges_families() {
        let dir = std::env::temp_dir().join(format!("split_dedupe_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("input.jsonl");
        fs::write(&path, "{\"id\":\"first\",\"family\":\"left\",\"kind\":\"expr\",\"input\":{\"b\":2,\"a\":1},\"expected\":{\"x\":1}}\n{\"id\":\"second\",\"family\":\"right\",\"kind\":\"expr\",\"input\":{\"a\":1,\"b\":2},\"expected\":{\"x\":1}}\n").unwrap();
        let cases = read_cases(&path, true).unwrap();
        assert_eq!(cases.len(), 1);
        assert_eq!(cases[0].id, "first");
        assert_eq!(cases[0].family, "left");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dedupe_conflicting_expected_fails_categorically() {
        let dir = std::env::temp_dir().join(format!("split_conflict_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("input.jsonl");
        fs::write(&path, "{\"id\":\"one\",\"family\":\"a\",\"kind\":\"expr\",\"input\":1,\"expected\":0}\n{\"id\":\"two\",\"family\":\"b\",\"kind\":\"expr\",\"input\":1,\"expected\":2}\n").unwrap();
        let error = match read_cases(&path, true) {
            Ok(_) => panic!("expected dedupe conflict"),
            Err(error) => error,
        };
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("dedupe conflict"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dedupe_transitively_unions_connected_families() {
        let dir = std::env::temp_dir().join(format!("split_transitive_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("input.jsonl");
        fs::write(&path, "{\"id\":\"one\",\"family\":\"a\",\"kind\":\"expr\",\"input\":1,\"expected\":0}\n{\"id\":\"two\",\"family\":\"b\",\"kind\":\"expr\",\"input\":2,\"expected\":0}\n{\"id\":\"three\",\"family\":\"c\",\"kind\":\"expr\",\"input\":1,\"expected\":0}\n{\"id\":\"four\",\"family\":\"c\",\"kind\":\"expr\",\"input\":2,\"expected\":0}\n{\"id\":\"five\",\"family\":\"c\",\"kind\":\"expr\",\"input\":3,\"expected\":0}\n").unwrap();
        let cases = read_cases(&path, true).unwrap();
        assert_eq!(cases.len(), 3);
        assert!(cases.iter().all(|case| case.family == cases[0].family));
        let _ = fs::remove_dir_all(&dir);
    }
}
