const arr = [1, 2, 3];
arr.length = 0x7FFFFFFF;

try {
    const result = arr.push(4);
    print("PASS: push completed without crash, result:", result);

} catch(e) {                   
    if (e instanceof InternalError || e instanceof RangeError || e instanceof TypeError) {
        print("PASS: got graceful error:", e.message);
  } else {
      throw e;
  }
}
