"""Read fixed local fixtures with the official synchronous SDKs."""
import sys
import time
from azure.appconfiguration import AzureAppConfigurationClient
from azure.core.credentials import AccessToken
from azure.core.exceptions import HttpResponseError
from azure.keyvault.secrets import SecretClient


class LocalCredential:
    def __init__(self, token):
        self.token = token

    def get_token(self, *scopes, **kwargs):
        return AccessToken(self.token, int(time.time()) + 300)


def check(read, expected):
    assert read(True) == expected
    try:
        read(False)
    except HttpResponseError as error:
        assert error.status_code == 401, error
    else:
        raise AssertionError("Invalid credential accepted")


def secret(valid):
    credential = LocalCredential("local-token" if valid else "wrong")
    with SecretClient(url, credential, verify_challenge_resource=False, retry_total=0) as client:
        return client.get_secret("demo").value


def setting(valid):
    key = "bG9jYWw=" if valid else "d3Jvbmc="
    connection = f"Endpoint={url};Id=local;Secret={key}"
    with AzureAppConfigurationClient.from_connection_string(connection, retry_total=0) as client:
        return client.get_configuration_setting(key="demo").value


url = "https://127.0.0.1:" + str(int(sys.argv[1]))
check(secret, "sample-secret")
check(setting, "sample-setting")
print("Python: both reads and both 401s passed")
