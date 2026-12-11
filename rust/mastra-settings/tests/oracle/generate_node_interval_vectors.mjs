process.stderr.write("loaded\n");
setTimeout(() => {
  let n = 0;
  const id = setInterval(() => {
    n += 1;
    process.stderr.write(`tick ${n}\n`);
    if (n === 3) clearInterval(id);
  }, 10);
}, 300);
