const s = new DisposableStack();
s.adopt({}, () => { gc(); });
s.use({ [Symbol.dispose]() {} });
s.dispose();

