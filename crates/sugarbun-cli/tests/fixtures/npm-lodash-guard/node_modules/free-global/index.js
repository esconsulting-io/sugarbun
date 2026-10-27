/** Detect free variable `global` from Node.js. (lodash-es _freeGlobal.js) */
var freeGlobal = typeof global == 'object' && global && global.Object === Object && global;
var freeSelf = typeof self == 'object' && self && self.Object === Object && self;
var root = freeGlobal || freeSelf || Function('return this')();
export default root;
