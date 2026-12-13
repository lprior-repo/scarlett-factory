const arr = [{a:1}, {b:2}, {c:3}, {d:4}, {e:5}];
arr.length = 2;
arr.length = 5;
arr.push({f:6});
print(JSON.stringify(arr[3]));
