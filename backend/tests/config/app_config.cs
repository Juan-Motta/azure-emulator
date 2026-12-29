#:package Azure.Data.AppConfiguration@1.11.2

using Azure;
using Azure.Core;
using Azure.Core.Pipeline;
using Azure.Data.AppConfiguration;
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

var options = new ConfigurationClientOptions { Transport = transport };
var app = new ConfigurationClient($"Endpoint={url};Id=local;Secret=bG9jYWw=", options);
var key = "Demo:DotNet/Color";
var index = 0;
await foreach (var row in app.GetConfigurationSettingsAsync(new SettingSelector { KeyFilter = "Page:*" }))
    if (row.Value != (index++).ToString()) throw new Exception("Page order mismatch");
if (index != 101) throw new Exception("Incomplete list");
var first = (await app.AddConfigurationSettingAsync(key, "blue", "prod")).Value;
var item = (await app.GetConfigurationSettingAsync(key, "prod")).Value;
if (item.Value != "blue") throw new Exception("Read failed");
item.Value = "green";
await app.SetConfigurationSettingAsync(item, onlyIfUnchanged: true);
try
{
    await app.SetConfigurationSettingAsync(first, onlyIfUnchanged: true);
    throw new Exception("Stale write accepted");
}
catch (RequestFailedException e) when (e.Status == 412) { }

var values = new List<string>();
var filter = new SettingSelector { KeyFilter = "Demo:DotNet*", LabelFilter = "prod" };
await foreach (var entry in app.GetConfigurationSettingsAsync(filter))
    values.Add(entry.Value);
if (!values.SequenceEqual(new[] { "green" })) throw new Exception("Filter failed");
await app.DeleteConfigurationSettingAsync(key, "prod");
try
{
    await app.GetConfigurationSettingAsync(key, "prod");
    throw new Exception("Delete failed");
}
catch (RequestFailedException e) when (e.Status == 404) { }
Console.WriteLine(".NET CRUD, labels, filters and ETags passed");
