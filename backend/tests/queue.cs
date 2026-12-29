#:package Azure.Storage.Queues@12.28.2
#:include StorageRetry.cs

using Azure.Storage.Queues;
using System.Diagnostics;

const string key = "Eby8vdM02xNOcqFlqUwJPLlmEtlCDXJ1OUzFT50uSRZ6IFsuFq2UVErCz4I6tq/K1SZFPTOtr/KBHBeksoGMGw==";
var binary = Environment.GetEnvironmentVariable("AZEMU_BIN")
    ?? (OperatingSystem.IsWindows() ? "target/debug/azemu.exe" : "target/debug/azemu");
var data = Directory.CreateTempSubdirectory("azemu-");
try
{
    using var server = Process.Start(new ProcessStartInfo(Path.GetFullPath(binary))
    {
        ArgumentList = { "start", "--ephemeral", "--fail-queue", "4" },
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

        var connection = $"DefaultEndpointsProtocol=http;AccountName=devstoreaccount1;AccountKey={key};QueueEndpoint={endpoint}";
        await StorageRetry.CheckAsync(() => new QueueClientOptions(),
            options => new QueueServiceClient(connection, options).GetQueueClient("jobs").CreateAsync());

        var service = new QueueServiceClient(connection);
        var queue = service.GetQueueClient("jobs");
        var other = service.GetQueueClient("jobs-two");
        await other.CreateAsync();
        var names = new List<string>();
        await foreach (var page in service.GetQueuesAsync(prefix: "jobs").AsPages(pageSizeHint: 1))
            names.AddRange(page.Values.Select(item => item.Name));
        if (!names.SequenceEqual(new[] { "jobs", "jobs-two" }))
            throw new InvalidDataException("Unexpected queue list.");

        await queue.SendMessageAsync("original");
        var reads = await Task.WhenAll(queue.ReceiveMessagesAsync(1), queue.ReceiveMessagesAsync(1));
        var message = reads.SelectMany(response => response.Value).Single();
        if (message.MessageText != "original" || message.DequeueCount != 1)
            throw new InvalidDataException("Unexpected message.");
        var updated = (await queue.UpdateMessageAsync(
            message.MessageId, message.PopReceipt, "updated & visible", TimeSpan.Zero)).Value;
        if (updated.PopReceipt == message.PopReceipt ||
            (await queue.PeekMessageAsync()).Value.MessageText != "updated & visible")
            throw new InvalidDataException("Message update failed.");
        var received = (await queue.ReceiveMessageAsync()).Value;
        if (received.MessageId != message.MessageId || received.DequeueCount != 2)
            throw new InvalidDataException("Unexpected redelivery.");
        await queue.DeleteMessageAsync(received.MessageId, received.PopReceipt);
        await queue.SendMessageAsync("clear this");
        await queue.ClearMessagesAsync();
        if ((await queue.PeekMessagesAsync()).Value.Length != 0)
            throw new InvalidDataException("Queue was not cleared.");
        await queue.DeleteAsync();
        await other.DeleteAsync();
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
Console.WriteLine(".NET Queue SDK lifecycle, retry and concurrency passed");
