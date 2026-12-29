#:package Azure.Data.Tables@12.13.0
#:include StorageRetry.cs

using Azure.Data.Tables;
using System.Diagnostics;

const string key = "Eby8vdM02xNOcqFlqUwJPLlmEtlCDXJ1OUzFT50uSRZ6IFsuFq2UVErCz4I6tq/K1SZFPTOtr/KBHBeksoGMGw==";
var binary = Environment.GetEnvironmentVariable("AZEMU_BIN")
    ?? (OperatingSystem.IsWindows() ? "target/debug/azemu.exe" : "target/debug/azemu");
var data = Directory.CreateTempSubdirectory("azemu-");
try
{
    using var server = Process.Start(new ProcessStartInfo(Path.GetFullPath(binary))
    {
        ArgumentList = { "start", "--ephemeral", "--fail-table", "4" },
        Environment = { ["TMPDIR"] = data.FullName, ["TEMP"] = data.FullName, ["TMP"] = data.FullName },
        UseShellExecute = false,
        RedirectStandardOutput = true
    }) ?? throw new InvalidOperationException("Could not start azemu.");

    try
    {
        await server.StandardOutput.ReadLineAsync().WaitAsync(TimeSpan.FromSeconds(10)); // Blob
        var line = await server.StandardOutput.ReadLineAsync().WaitAsync(TimeSpan.FromSeconds(10));
        if (!Uri.TryCreate(line, UriKind.Absolute, out var endpoint) ||
            endpoint.Scheme != "http" || endpoint.Host != "127.0.0.1" ||
            endpoint.PathAndQuery != "/devstoreaccount1")
            throw new InvalidOperationException($"Unexpected emulator endpoint: {line}");

        var connection = $"DefaultEndpointsProtocol=http;AccountName=devstoreaccount1;AccountKey={key};TableEndpoint={endpoint}";
        await StorageRetry.CheckAsync(() => new TableClientOptions(),
            options => new TableServiceClient(connection, options).GetTableClient("Orders").CreateAsync());

        var service = new TableServiceClient(connection);
        var table = service.GetTableClient("Orders");
        var names = new List<string>();
        await foreach (var item in service.QueryAsync())
            names.Add(item.Name);
        if (!names.SequenceEqual(new[] { "Orders" }))
            throw new InvalidDataException("Unexpected table list.");

        await table.AddEntityAsync(new TableEntity("a", "1") { ["Active"] = true, ["Count"] = 1 });
        await table.AddEntityAsync(new TableEntity("b", "2"));
        var keys = new List<string>();
        await foreach (var item in table.QueryAsync<TableEntity>("PartitionKey eq 'a'"))
            keys.Add(item.RowKey);
        if (!keys.SequenceEqual(new[] { "1" }))
            throw new InvalidDataException("Unexpected partition contents.");

        var before = (await table.GetEntityAsync<TableEntity>("a", "1")).Value;
        var writes = await Task.WhenAll(new[] { 2, 3 }.Select(async count =>
        {
            try
            {
                await table.UpdateEntityAsync(new TableEntity("a", "1") { ["Count"] = count },
                    before.ETag, TableUpdateMode.Merge);
                return count;
            }
            catch (Azure.RequestFailedException e) when (e.Status == 412) { return 0; }
        }));
        var winner = writes.Single(count => count != 0);
        var after = (await table.GetEntityAsync<TableEntity>("a", "1")).Value;
        if (after.GetInt32("Count") != winner || after.GetBoolean("Active") != true ||
            after.ETag == before.ETag || after.Timestamp is null)
            throw new InvalidDataException("Unexpected merged entity.");
        await table.DeleteEntityAsync("a", "1", after.ETag);
        await table.DeleteAsync();
    }
    finally
    {
        if (!server.HasExited)
            server.Kill();
        await server.WaitForExitAsync();
    }
}
finally
{
    data.Delete(recursive: true);
}
Console.WriteLine(".NET Table SDK lifecycle, retry and concurrency passed");
