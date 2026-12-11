function* x() {
    for (var e of yield []);
}
var g = x();
g.next();
g.return("test");
