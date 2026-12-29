#:package Microsoft.Azure.Cosmos@3.65.0
#:package Newtonsoft.Json@13.0.3

using Microsoft.Azure.Cosmos;
using System.Net;
using System.Security.Cryptography.X509Certificates;
using System.Text;

var url = new Uri($"https://127.0.0.1:{int.Parse(args[0])}");
using var root = X509Certificate2.CreateFromPem(File.ReadAllText(args[1]));
using var handler = new SocketsHttpHandler { AllowAutoRedirect = false };
handler.SslOptions.CertificateChainPolicy = new X509ChainPolicy {
    TrustMode = X509ChainTrustMode.CustomRootTrust,
    CustomTrustStore = { root },
    RevocationMode = X509RevocationMode.NoCheck
};

async Task Read(string key, bool checkResources = false)
{
    var options = new CosmosClientOptions {
        ConnectionMode = ConnectionMode.Gateway,
        LimitToEndpoint = true,
        HttpClientFactory = () => new HttpClient(handler, disposeHandler: false),
        CosmosClientTelemetryOptions = new CosmosClientTelemetryOptions { DisableSendingMetricsToService = true }
    };
    using var client = new CosmosClient(url.AbsoluteUri, Convert.ToBase64String(Encoding.ASCII.GetBytes(key)), options);
    var account = await client.ReadAccountAsync();
    if (account.Id != "azemu" || account.ReadableRegions.Single().Endpoint.ToString() != url.AbsoluteUri
        || account.WritableRegions.Single().Endpoint.ToString() != url.AbsoluteUri)
        throw new Exception("Unexpected account or region");
    if (checkResources)
        await Resources(client, args[2] == "cosmos");
}

static async Task Resources(CosmosClient client, bool standalone)
{
    var orders = await client.GetContainer("Store", "Orders").ReadContainerAsync();
    if (orders.Resource.PartitionKeyPath != "/tenant") throw new Exception("Unexpected partition key");
    var items = client.GetContainer("Store", "Orders");
    var key = new PartitionKey("b");
    var shared = await items.ReadItemAsync<Newtonsoft.Json.Linq.JObject>("same", key);
    if ((int?)shared.Resource["value"] != 2) throw new Exception("Unexpected partition");
    if (standalone) {
        var other = await items.ReadItemAsync<Newtonsoft.Json.Linq.JObject>("same", new PartitionKey("a"));
        if ((int?)other.Resource["value"] != 1) throw new Exception("Unexpected partition a");
    }
    var products = client.GetContainer("Store", "Products");
    var sql = new QueryDefinition("SELECT VALUE c.price FROM c WHERE c.price >= @min")
        .WithParameter("@min", 10);
    using var pages = products.GetItemQueryIterator<int>(sql, requestOptions:
        new QueryRequestOptions { PartitionKey = new PartitionKey("a"), MaxItemCount = 1 });
    var prices = new List<int>();
    while (pages.HasMoreResults) {
        var page = await pages.ReadNextAsync();
        if (page.Count > 1) throw new Exception("Page exceeded MaxItemCount");
        prices.AddRange(page);
        if (prices.Count < 2 && string.IsNullOrEmpty(page.ContinuationToken))
            throw new Exception("Missing continuation token");
    }
    if (!prices.Order().SequenceEqual(new[] { 10, 20 })) throw new Exception("Unexpected query page");
    using var all = products.GetItemQueryIterator<int>("SELECT VALUE c.price FROM c WHERE c.price > 10");
    prices.Clear();
    while (all.HasMoreResults) prices.AddRange(await all.ReadNextAsync());
    if (!prices.Order().SequenceEqual(new[] { 20, 30 })) throw new Exception("Unexpected cross-partition results");
    Console.WriteLine(".NET: partitioned and cross-partition queries passed");
    var doc = new { id = "dotnet", tenant = "b", value = 1 };
    var first = await items.CreateItemAsync(doc, key);
    var condition = new ItemRequestOptions { IfMatchEtag = first.ETag };
    var replaced = await items.ReplaceItemAsync(new { doc.id, doc.tenant, value = 2 }, doc.id, key, condition);
    if (string.IsNullOrEmpty(replaced.ETag) || replaced.ETag == first.ETag)
        throw new Exception("Expected a new ETag");
    try {
        await items.ReplaceItemAsync(doc, doc.id, key, condition);
        throw new Exception("Stale replacement accepted");
    }
    catch (CosmosException e) when (e.StatusCode == HttpStatusCode.PreconditionFailed) { }
    var updated = await items.ReadItemAsync<Newtonsoft.Json.Linq.JObject>(doc.id, key);
    if ((int?)updated.Resource["value"] != 2 || updated.ETag != replaced.ETag)
        throw new Exception("Unexpected replacement");
    await items.DeleteItemAsync<object>(doc.id, key);
    using var missing = await items.ReadItemStreamAsync(doc.id, key);
    if (missing.StatusCode != HttpStatusCode.NotFound) throw new Exception("Item still exists");
    Console.WriteLine(".NET: partitioned CRUD passed");
    if (!standalone) await client.GetDatabase("Node").DeleteAsync();
    var db = (await client.CreateDatabaseAsync("DotNet")).Database;
    var container = (await db.CreateContainerAsync("Events", "/tenant")).Container;
    if ((await db.ReadAsync()).Resource.Id != "DotNet" ||
        (await container.ReadContainerAsync()).Resource.PartitionKeyPath != "/tenant")
        throw new Exception("Unexpected resource metadata");
    using var feed = db.GetContainerQueryIterator<ContainerProperties>();
    if ((await feed.ReadNextAsync()).Single().Id != "Events") throw new Exception("Unexpected feed");
    await container.DeleteContainerAsync();
    await db.DeleteAsync();
    if (!standalone) Console.WriteLine(".NET: cross-client read, create, list and delete passed");
}

await Read("0123456789abcdef0123456789abcdef", args.Length > 2 && args[2] is "resources" or "cosmos");
try {
    await Read(new string('0', 32));
    throw new Exception("Invalid account key accepted");
}
catch (CosmosException e) when (e.StatusCode == HttpStatusCode.Unauthorized) { }
Console.WriteLine(".NET: Gateway discovery and 401 passed");
