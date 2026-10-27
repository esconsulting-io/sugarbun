const crypto = require("crypto");
module.exports = { id: () => crypto.randomBytes(4).toString("hex") };
