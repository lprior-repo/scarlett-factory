new Set([{}]).union(new Set([9]));
new Set([{}]).symmetricDifference(new Set([9]));

new Set([1]).symmetricDifference(new Set([{}]));

var o1 = {};
new Set([o1, 1, 2]).intersection(new Set([o1]));

var o2 = {};
new Set([o2]).intersection(new Set([o2, 1, 2]));

new Set([{}]).difference(new Set([9]));
