function EventEmitter() { this._handlers = {}; }
EventEmitter.prototype.on = function (name, fn) { (this._handlers[name] = this._handlers[name] || []).push(fn); return this; };
EventEmitter.prototype.emit = function (name, ...args) { (this._handlers[name] || []).forEach((fn) => fn(...args)); return true; };
module.exports = EventEmitter;
module.exports.EventEmitter = EventEmitter;
