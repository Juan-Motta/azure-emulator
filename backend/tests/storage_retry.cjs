const assert = require("node:assert/strict");
const responses = require("node:diagnostics_channel").channel("http.client.response.finish");

// Only observe the serial create calls, never the later concurrent operations.
module.exports = async function checkRetry(create) {
  for (const [retries, expected] of [[0, [503]], [1, [503, 503]], [1, [503, 201]]]) {
    const statuses = [];
    const record = ({ response }) => statuses.push(response.statusCode);
    responses.subscribe(record);
    try {
      if (expected.at(-1) === 503) await assert.rejects(create(retries), { statusCode: 503 });
      else await create(retries);
      assert.deepEqual(statuses, expected);
    } finally {
      responses.unsubscribe(record);
    }
  }
};
