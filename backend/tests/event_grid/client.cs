#:property PublishAot=false
#:package Azure.Messaging.EventGrid@5.0.0

using Azure;
using Azure.Core;
using Azure.Core.Pipeline;
using Azure.Messaging;
using Azure.Messaging.EventGrid;
using System.Security.Cryptography.X509Certificates;

var url = new Uri($"https://127.0.0.1:{int.Parse(args[0])}/api/events");
using var root = X509Certificate2.CreateFromPem(File.ReadAllText(args[1]));
using var handler = new SocketsHttpHandler { AllowAutoRedirect = false };
handler.SslOptions.CertificateChainPolicy = new X509ChainPolicy {
    TrustMode = X509ChainTrustMode.CustomRootTrust,
    CustomTrustStore = { root },
    RevocationMode = X509RevocationMode.NoCheck
};
using var http = new HttpClient(handler);
var transport = new HttpClientTransport(http);
var schema = Environment.GetEnvironmentVariable("PROBE_SCHEMA");
var options = new EventGridPublisherClientOptions { Transport = transport };
EventGridPublisherClient Publisher(string key) => new(url, new AzureKeyCredential(key), options);
CloudEvent Cloud(int n) => new("/orders", "Order.Created", new { sdk = "dotnet", n });
EventGridEvent Grid(int n) => new("/orders", "Order.Created", "1", new { sdk = "dotnet", n });
Task Single(EventGridPublisherClient client) => schema == "CloudEvent"
    ? client.SendEventAsync(Cloud(1)) : client.SendEventAsync(Grid(1));

var client = Publisher("local-key");
await Single(client);
if (schema == "CloudEvent")
    await client.SendEventsAsync(new[] { Cloud(2), Cloud(3) });
else
    await client.SendEventsAsync(new[] { Grid(2), Grid(3) });

try { await Single(Publisher("wrong")); }
catch (RequestFailedException e) when (e.Status == 401)
{
    Console.WriteLine($".NET: {schema} single, batch and invalid key passed");
    return;
}
throw new Exception("Invalid key accepted");
