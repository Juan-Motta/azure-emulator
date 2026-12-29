#:package Azure.Security.KeyVault.Secrets@4.12.0
#:package Azure.Data.AppConfiguration@1.11.2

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

async Task<string> Secret(bool valid)
{
    var options = new SecretClientOptions { Transport = transport, DisableChallengeResourceVerification = true };
    var client = new SecretClient(url, new LocalCredential(valid ? "local-token" : "wrong"), options);
    return (await client.GetSecretAsync("demo")).Value.Value;
}

async Task<string> Setting(bool valid)
{
    var key = valid ? "bG9jYWw=" : "d3Jvbmc=";
    var options = new ConfigurationClientOptions { Transport = transport };
    var client = new ConfigurationClient($"Endpoint={url};Id=local;Secret={key}", options);
    return (await client.GetConfigurationSettingAsync("demo")).Value.Value;
}

static async Task Check(Func<bool, Task<string>> read, string expected)
{
    if (await read(true) != expected) throw new Exception("Unexpected value");
    try { await read(false); }
    catch (RequestFailedException e) when (e.Status == 401) { return; }
    throw new Exception("Invalid credential accepted");
}

await Check(Secret, "sample-secret");
await Check(Setting, "sample-setting");
Console.WriteLine(".NET: both reads and both 401s passed");

sealed class LocalCredential(string token) : TokenCredential
{
    public override AccessToken GetToken(TokenRequestContext context, CancellationToken cancellationToken)
        => new(token, DateTimeOffset.UtcNow.AddMinutes(5));

    public override ValueTask<AccessToken> GetTokenAsync(TokenRequestContext context, CancellationToken cancellationToken)
        => ValueTask.FromResult(GetToken(context, cancellationToken));
}
