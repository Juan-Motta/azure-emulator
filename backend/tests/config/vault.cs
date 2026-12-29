#:package Microsoft.Extensions.Configuration.AzureAppConfiguration@8.6.1
#:package Azure.Data.AppConfiguration@1.11.2
#:package Azure.Security.KeyVault.Secrets@4.12.0

using Microsoft.Extensions.Configuration;
using Microsoft.Extensions.Configuration.AzureAppConfiguration;
using Azure;
using Azure.Core;
using Azure.Core.Pipeline;
using Azure.Data.AppConfiguration;
using Azure.Security.KeyVault.Secrets;
using System.Security.Cryptography.X509Certificates;

var url = new Uri($"https://127.0.0.1:{int.Parse(args[0])}");
using var root = X509Certificate2.CreateFromPem(File.ReadAllText(args[1]));
using var handler = new SocketsHttpHandler { AllowAutoRedirect = false };
handler.SslOptions.CertificateChainPolicy = new X509ChainPolicy {
    TrustMode = X509ChainTrustMode.CustomRootTrust,
    CustomTrustStore = { root },
    RevocationMode = X509RevocationMode.NoCheck
};
using var http = new HttpClient(handler);
var transport = new HttpClientTransport(http);

var options = new SecretClientOptions { Transport = transport, DisableChallengeResourceVerification = true };
var client = new SecretClient(url, new LocalCredential("local-token"), options);
var endpoint = $"https://127.0.0.1:{int.Parse(args[2])}";
var connection = $"Endpoint={endpoint};Id=local;Secret=bG9jYWw=";
var app = new ConfigurationClient(connection,
    new ConfigurationClientOptions { Transport = transport });
foreach (var (label, expected) in new[] { ("latest", "three"), ("pinned", "two") })
{
    var setting = (await app.GetConfigurationSettingAsync("Demo:Secret", label)).Value;
    var reference = (SecretReferenceConfigurationSetting)setting;
    var id = new KeyVaultSecretIdentifier(reference.SecretId);
    if (id.VaultUri != url || (await client.GetSecretAsync(id.Name, id.Version)).Value.Value != expected)
        throw new Exception("Unexpected secret reference");
}
Console.WriteLine(".NET: latest and pinned references passed");

var refreshInterval = TimeSpan.FromMinutes(1);
IConfigurationRefresher refresher = null!;
var config = new ConfigurationBuilder().AddAzureAppConfiguration(options =>
{
    options.ReplicaDiscoveryEnabled = false;
    options.Connect(connection)
        .ConfigureClientOptions(o => o.Transport = transport)
        .Select("Demo:Secret", "latest")
        .ConfigureKeyVault(kv => kv.Register(client).SetSecretRefreshInterval(refreshInterval));
    refresher = options.GetRefresher();
}).Build();
if (config["Demo:Secret"] != "three") throw new Exception("Initial provider resolution failed");
var before = (await app.GetConfigurationSettingAsync("Demo:Secret", "latest")).Value;
await client.SetSecretAsync("demo", "four");
await Task.Delay(refreshInterval + TimeSpan.FromSeconds(1));
await refresher.RefreshAsync();
var after = (await app.GetConfigurationSettingAsync("Demo:Secret", "latest")).Value;
if (config["Demo:Secret"] != "four" || before.ETag != after.ETag)
    throw new Exception("Provider did not pick up rotation with unchanged ETag");
Console.WriteLine(".NET: provider refreshed a rotated secret with unchanged ETag");

var names = new HashSet<string>();
await foreach (var item in client.GetPropertiesOfSecretsAsync()) names.Add(item.Name);
if (names.Count != 27 || (await client.GetSecretAsync("node")).Value.Value != "two")
    throw new Exception("Cross-client read failed");

var first = (await client.SetSecretAsync("dotnet", "one")).Value;
await client.SetSecretAsync("dotnet", "two");
if ((await client.GetSecretAsync("dotnet", first.Properties.Version)).Value.Value != "one")
    throw new Exception("Version read failed");
var deleted = await client.StartDeleteSecretAsync("dotnet");
await deleted.WaitForCompletionAsync();
await client.PurgeDeletedSecretAsync("dotnet");
try {
    await client.GetDeletedSecretAsync("dotnet");
    throw new Exception("Purged secret still exists");
}
catch (RequestFailedException e) when (e.Status == 404) { }
Console.WriteLine(".NET: paging, versions, deletion and purge passed");

sealed class LocalCredential(string token) : TokenCredential
{
    public override AccessToken GetToken(TokenRequestContext context, CancellationToken cancellationToken)
        => new(token, DateTimeOffset.UtcNow.AddMinutes(5));

    public override ValueTask<AccessToken> GetTokenAsync(TokenRequestContext context, CancellationToken cancellationToken)
        => ValueTask.FromResult(GetToken(context, cancellationToken));
}
