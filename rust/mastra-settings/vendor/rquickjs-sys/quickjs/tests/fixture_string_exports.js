export const regularExport = "regular";
const value1 = "value-1";
const value2 = "value-2";

export { value1 as "string-export-1" };
export { value2 as "string-export-2" };

const mixed = "mixed-value";
export { mixed as normalName, mixed as "string-name" };
