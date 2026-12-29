#:property PublishAot=false
#:package Azure.Identity@1.21.0
#:package Azure.Security.KeyVault.Secrets@4.12.0
#:package Azure.Data.AppConfiguration@1.11.2

using Azure.Security.KeyVault.Secrets;
using Azure.Data.AppConfiguration;
using Azure.Core;
using Azure.Core.Pipeline;
using Azure.Identity;
using System.Security.Cryptography.X509Certificates;
using System.Text.Json;

using var root = X509Certificate2.CreateFromPem(File.ReadAllText(args[1]));
using var handler = new SocketsHttpHandler { AllowAutoRedirect = false };
handler.SslOptions.CertificateChainPolicy = new X509ChainPolicy {
    TrustMode = X509ChainTrustMode.CustomRootTrust,
    CustomTrustStore = { root },
    RevocationMode = X509RevocationMode.NoCheck
};
using var http = new HttpClient(handler);
const string tenant = "00000000-0000-0000-0000-000000000001";
var authority = new Uri($"https://127.0.0.1:{int.Parse(args[0])}");
var issuer = $"{authority}{tenant}";
// This SDK builds the token URL directly, so check discovery separately.
using var metadata = JsonDocument.Parse(await http.GetStringAsync(
    $"{issuer}/v2.0/.well-known/openid-configuration"));
if (metadata.RootElement.GetProperty("issuer").GetString() != $"{issuer}/v2.0" ||
    metadata.RootElement.GetProperty("token_endpoint").GetString() != $"{issuer}/oauth2/v2.0/token" ||
    metadata.RootElement.GetProperty("jwks_uri").GetString() != $"{issuer}/discovery/v2.0/keys")
    throw new Exception("Unexpected authority metadata");

var options = new ClientSecretCredentialOptions {
    AuthorityHost = authority,
    DisableInstanceDiscovery = true,
    Transport = new HttpClientTransport(http)
};

ClientSecretCredential Credential(string secret) => new(
    tenant,
    Environment.GetEnvironmentVariable("AZEMU_CLIENT_ID")!,
    secret, options
);

var scope = new TokenRequestContext(["https://vault.azure.net/.default"]);
var auth = Credential(Environment.GetEnvironmentVariable("AZEMU_CLIENT_SECRET")!);
var service = args.Length > 2 ? args[2] : "identity";
if (service == "identity") {
    var token = await auth.GetTokenAsync(scope);
    if (token.Token.Split('.').Length != 3 || Math.Abs((token.ExpiresOn - DateTimeOffset.UtcNow).TotalSeconds - 300) > 5)
        throw new Exception("Invalid token or expiry");
    var configToken = await auth.GetTokenAsync(new TokenRequestContext(["https://appconfig.azure.com/.default"]));
    if (configToken.Token == token.Token) throw new Exception("Token reused across scopes");
}
if (service != "app-config") {
    var vault = new SecretClient(new Uri(Environment.GetEnvironmentVariable("AZEMU_VAULT")!), auth,
        new SecretClientOptions { Transport = options.Transport, DisableChallengeResourceVerification = true });
    var first = (await vault.SetSecretAsync("dotnet", "secret")).Value;
    if ((await vault.GetSecretAsync("dotnet")).Value.Value != "secret") throw new Exception("Vault mismatch");
    if (service == "vault") {
        var second = (await vault.SetSecretAsync("dotnet", "rotated")).Value;
        if (string.IsNullOrEmpty(first.Properties.Version) || first.Properties.Version == second.Properties.Version ||
            (await vault.GetSecretAsync("dotnet")).Value.Value != "rotated" ||
            (await vault.GetSecretAsync("dotnet", first.Properties.Version)).Value.Value != "secret")
            throw new Exception("Secret version mismatch");
        return;
    }
}
var config = new ConfigurationClient(new Uri(Environment.GetEnvironmentVariable("AZEMU_CONFIG")!), auth,
    new ConfigurationClientOptions { Transport = options.Transport });
var original = (await config.SetConfigurationSettingAsync("dotnet", "setting")).Value;
var item = (await config.GetConfigurationSettingAsync("dotnet")).Value;
if (item.Value != "setting") throw new Exception("Setting mismatch");
if (service == "app-config") {
    item.Value = "updated";
    await config.SetConfigurationSettingAsync(item, onlyIfUnchanged: true);
    try {
        await config.SetConfigurationSettingAsync(original, onlyIfUnchanged: true);
        throw new Exception("Stale write accepted");
    }
    catch (Azure.RequestFailedException error) when (error.Status == 412) { }
    if ((await config.GetConfigurationSettingAsync("dotnet")).Value.Value != "updated")
        throw new Exception("Setting overwritten");
    return;
}
try {
    await Credential("wrong").GetTokenAsync(scope);
    throw new Exception("Invalid secret accepted");
}
catch (AuthenticationFailedException error) when (error.ToString().Contains("invalid_client")) { }
Console.WriteLine(".NET: JWT, Vault, App Configuration and invalid_client passed");
