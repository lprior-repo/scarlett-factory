// Node 24.14.0 reference for a plugin whose interval keeps firing after its load settles and is cleared from
// a later callback. Run: node tests/oracle/generate_node_interval_vectors.mjs (the stderr lines are the vector).
process.stderr.write("loaded\n");
setTimeout(() => {
  let n = 0;
  const id = setInterval(() => {
    n += 1;
    process.stderr.write(`tick ${n}\n`);
    if (n === 3) clearInterval(id);
  }, 10);
}, 300);
