const assert = require("node:assert/strict");
const { SecretClient } = require("@azure/keyvault-secrets");
const { AppConfigurationClient } = require("@azure/app-configuration");

const url = "https://127.0.0.1:" + Number(process.argv[2]);

async function secret(valid) {
  const credential = {
    async getToken() {
      return { token: valid ? "local-token" : "wrong", expiresOnTimestamp: Date.now() + 300000 };
    }
  };
  const client = new SecretClient(url, credential, { disableChallengeResourceVerification: true });
  return (await client.getSecret("demo")).value;
}

async function setting(valid) {
  const key = valid ? "bG9jYWw=" : "d3Jvbmc=";
  const client = new AppConfigurationClient(`Endpoint=${url};Id=local;Secret=${key}`);
  return (await client.getConfigurationSetting({ key: "demo" })).value;
}

async function main() {
  for (const [read, expected] of [[secret, "sample-secret"], [setting, "sample-setting"]]) {
    assert.equal(await read(true), expected);
    await assert.rejects(read(false), { statusCode: 401 });
  }
  console.log("JavaScript: both reads and both 401s passed");
}

main().catch(error => { console.error(error.message); process.exitCode = 1; });
