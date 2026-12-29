const assert = require("node:assert/strict");
const { AppConfigurationClient, parseSecretReference } = require("@azure/app-configuration");
const { SecretClient, parseKeyVaultSecretIdentifier } = require("@azure/keyvault-secrets");

async function main() {
  const vaultUrl = "https://127.0.0.1:" + Number(process.argv[2]);
  const client = new SecretClient(vaultUrl, {
    async getToken() {
      return { token: "local-token", expiresOnTimestamp: Date.now() + 300000 };
    },
  }, { disableChallengeResourceVerification: true });

  const endpoint = "https://127.0.0.1:" + Number(process.argv[3]);
  const app = new AppConfigurationClient(`Endpoint=${endpoint};Id=local;Secret=bG9jYWw=`);
  for (const [label, expected] of [["latest", "three"], ["pinned", "two"]]) {
    const setting = await app.getConfigurationSetting({ key: "Demo:Secret", label });
    const { secretId } = parseSecretReference(setting).value;
    const id = parseKeyVaultSecretIdentifier(secretId);
    assert.deepEqual(JSON.parse(setting.value), { uri: secretId });
    assert.equal(id.vaultUrl, vaultUrl);
    assert.equal((await client.getSecret(id.name, { version: id.version })).value, expected);
  }
  console.log("JavaScript: latest and pinned references passed");

  const names = new Set();
  for await (const item of client.listPropertiesOfSecrets()) names.add(item.name);
  assert.equal(names.size, 26);
  const first = await client.setSecret("node", "one");
  await client.setSecret("node", "two");
  assert.equal((await client.getSecret("node", { version: first.properties.version })).value, "one");
  const options = { intervalInMs: 50 };
  await (await client.beginDeleteSecret("node", options)).pollUntilDone();
  assert.equal((await client.getDeletedSecret("node")).name, "node");
  await (await client.beginRecoverDeletedSecret("node", options)).pollUntilDone();
  assert.equal((await client.getSecret("node")).value, "two");
  console.log("JavaScript: paging, versions, deletion and recovery passed");
}

main().catch(error => {
  console.error(error);
  process.exitCode = 1;
});
