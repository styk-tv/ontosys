const { Address: Addr } = require("./common");
/** A spec.
 * @typedef {Object} Spec
 * @property {string} name - The name of the thing.
 * @property {number} [replicas=1] - How many replicas.
 * @property {string[]} tags - The tags.
 * @property {Addr} [address] - Where.
 */
class Spec {
  constructor(name) {
    /** The name of the thing. @type {string} */
    this.name = name;
  }
}
module.exports = { Spec };
