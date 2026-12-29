const assert = require("node:assert/strict");
const { ClientSecretCredential } = require("@azure/identity");

const { SecretClient } = require("@azure/keyvault-secrets");
const { AppConfigurationClient } = require("@azure/app-configuration");
const scope = "https://vault.azure.net/.default";

function credential(secret) {
  return new ClientSecretCredential(
    "00000000-0000-0000-0000-000000000001",
    process.env.AZEMU_CLIENT_ID,
    secret,
    { authorityHost: "https://127.0.0.1:" + Number(process.argv[2]), disableInstanceDiscovery: true }
  );
}

async function run() {
  const auth = credential(process.env.AZEMU_CLIENT_SECRET);
  const service = process.argv[4] ?? "identity";
  if (service === "identity") {
    const token = await auth.getToken(scope);
    assert.ok(token.token.split(".").length === 3);
    assert.ok(Math.abs(token.expiresOnTimestamp - Date.now() - 300000) <= 5000);
    const configToken = await auth.getToken("https://appconfig.azure.com/.default");
    assert.ok(configToken.token !== token.token, "Token reused across scopes");
  }
  if (service !== "app-config") {
    const vault = new SecretClient(process.env.AZEMU_VAULT, auth, { disableChallengeResourceVerification: true });
    const first = await vault.setSecret("javascript", "secret");
    assert.equal((await vault.getSecret("javascript")).value, "secret");
    if (service === "vault") {
      const second = await vault.setSecret("javascript", "rotated");
      const version = first.properties.version;
      assert.ok(version && version !== second.properties.version);
      assert.equal((await vault.getSecret("javascript")).value, "rotated");
      assert.equal((await vault.getSecret("javascript", { version })).value, "secret");
      return;
    }
  }
  const config = new AppConfigurationClient(process.env.AZEMU_CONFIG, auth);
  const first = await config.setConfigurationSetting({ key: "javascript", value: "setting" });
  assert.equal((await config.getConfigurationSetting({ key: "javascript" })).value, "setting");
  if (service === "app-config") {
    await config.setConfigurationSetting({ ...first, value: "updated" }, { onlyIfUnchanged: true });
    await assert.rejects(config.setConfigurationSetting(first, { onlyIfUnchanged: true }), { statusCode: 412 });
    assert.equal((await config.getConfigurationSetting({ key: "javascript" })).value, "updated");
    return;
  }
  await assert.rejects(credential("wrong").getToken(scope), /invalid_client/);
  console.log("JavaScript: JWT, Vault, App Configuration and invalid_client passed");
}

run().catch(error => { console.error(error); process.exitCode = 1; });
