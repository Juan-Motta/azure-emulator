"""Azure Identity against the isolated loopback authority."""
import os
import sys
import time

from azure.appconfiguration import AzureAppConfigurationClient, ConfigurationSetting
from azure.keyvault.secrets import SecretClient
from azure.core import MatchConditions
from azure.core.exceptions import ClientAuthenticationError, HttpResponseError
from azure.identity import ClientSecretCredential


def credential(secret):
    return ClientSecretCredential(
        "00000000-0000-0000-0000-000000000001",
        os.environ["AZEMU_CLIENT_ID"],
        secret,
        authority=f"https://127.0.0.1:{int(sys.argv[1])}",
        disable_instance_discovery=True,
    )


service = sys.argv[3] if len(sys.argv) > 3 else "identity"
scope = "https://vault.azure.net/.default"
with credential(os.environ["AZEMU_CLIENT_SECRET"]) as auth:
    if service == "identity":
        token = auth.get_token(scope)
        assert token.token.count(".") == 2 and abs(token.expires_on - time.time() - 300) <= 5
        config_token = auth.get_token("https://appconfig.azure.com/.default")
        assert config_token.token != token.token
    if service != "app-config":
        with SecretClient(os.environ["AZEMU_VAULT"], auth, verify_challenge_resource=False, retry_total=0) as vault:
            first = vault.set_secret("python", "secret")
            assert vault.get_secret("python").value == "secret"
            if service == "vault":
                second = vault.set_secret("python", "rotated")
                assert first.properties.version and first.properties.version != second.properties.version
                assert vault.get_secret("python").value == "rotated"
                assert vault.get_secret("python", first.properties.version).value == "secret"
    if service != "vault":
        with AzureAppConfigurationClient(os.environ["AZEMU_CONFIG"], auth, retry_total=0) as config:
            setting = ConfigurationSetting(key="python", value="setting")
            first = config.set_configuration_setting(setting)
            assert config.get_configuration_setting(key="python").value == "setting"
            if service == "app-config":
                setting.value = "updated"
                config.set_configuration_setting(setting, match_condition=MatchConditions.IfNotModified, etag=first.etag)
                try:
                    config.set_configuration_setting(first, match_condition=MatchConditions.IfNotModified, etag=first.etag)
                except HttpResponseError as error:
                    assert error.status_code == 412
                else:
                    raise AssertionError("Stale write accepted")
                assert config.get_configuration_setting(key="python").value == "updated"

if service != "identity":
    sys.exit(0)

try:
    with credential("wrong") as invalid:
        invalid.get_token(scope)
except ClientAuthenticationError as error:
    assert "invalid_client" in str(error)
else:
    raise AssertionError("Invalid secret accepted")
print("Python: JWT, Vault, App Configuration and invalid_client passed")
