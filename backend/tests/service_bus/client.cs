#:property PublishAot=false
#:package Azure.Messaging.ServiceBus@7.21.0

using Azure.Messaging.ServiceBus;

var port = args.Length == 0 ? 5672 : int.Parse(args[0]);
var host = port == 5672 ? "localhost" : $"localhost:{port}";

static ServiceBusClient Connect(string key, string endpoint) => new(
    $"Endpoint=sb://{endpoint};SharedAccessKeyName=RootManageSharedAccessKey;" +
    $"SharedAccessKey={key};UseDevelopmentEmulator=true;",
    new ServiceBusClientOptions { RetryOptions = { MaxRetries = 0 } });

try
{
    await using var invalid = Connect("wrong", host);
    await using var probe = invalid.CreateSender("orders");
    await probe.SendMessageAsync(new ServiceBusMessage("invalid"));
    throw new Exception("Invalid key accepted");
}
catch (UnauthorizedAccessException) { }

await using var client = Connect("SAS_KEY_VALUE", host);
await using var sender = client.CreateSender("orders");
await sender.SendMessageAsync(new ServiceBusMessage("dotnet"));
await using var receiver = client.CreateReceiver("orders");
var message = await receiver.ReceiveMessageAsync(TimeSpan.FromSeconds(5));
if (message?.Body.ToString() != "dotnet") throw new Exception("Unexpected body");
await receiver.CompleteMessageAsync(message);
await using var ipv4 = Connect("SAS_KEY_VALUE", $"127.0.0.1:{port}");
await using var ipv4Sender = ipv4.CreateSender("orders");
await ipv4Sender.SendMessageAsync(new ServiceBusMessage("ipv4"));
var next = await receiver.ReceiveMessageAsync(TimeSpan.FromSeconds(5));
if (next?.Body.ToString() != "ipv4") throw new Exception("Unexpected IPv4 body");
await receiver.CompleteMessageAsync(next);
await sender.SendMessageAsync(new ServiceBusMessage("expired") { TimeToLive = TimeSpan.FromMilliseconds(100) });
await Task.Delay(250);
await sender.SendMessageAsync(new ServiceBusMessage("retry") { TimeToLive = TimeSpan.FromMinutes(1) });
var first = await receiver.ReceiveMessageAsync(TimeSpan.FromSeconds(5));
if (first?.Body.ToString() != "retry" || first.DeliveryCount != 1) throw new Exception("Expected first delivery");
var before = first.LockedUntil;
await Task.Delay(100);
await receiver.RenewMessageLockAsync(first);
if (first.LockedUntil <= before) throw new Exception("Renewal did not extend the lock");
await receiver.AbandonMessageAsync(first);
var retry = await receiver.ReceiveMessageAsync(TimeSpan.FromSeconds(5));
if (retry?.DeliveryCount != 2 || retry.SequenceNumber != first.SequenceNumber ||
    retry.LockToken == first.LockToken || retry.Body.ToString() != "retry")
    throw new Exception("Expected redelivery with a new lock");
await receiver.DeadLetterMessageAsync(retry, "Invalid", "bad data");
await receiver.CloseAsync();
await using (var dlq = client.CreateReceiver("orders", new ServiceBusReceiverOptions { SubQueue = SubQueue.DeadLetter }))
{
    var dead = await dlq.ReceiveMessageAsync(TimeSpan.FromSeconds(5));
    if (dead?.Body.ToString() != "retry" || dead.DeadLetterReason != "Invalid" ||
        dead.DeadLetterErrorDescription != "bad data") throw new Exception("Unexpected dead letter");
    await dlq.CompleteMessageAsync(dead);
}

await sender.SendMessageAsync(new ServiceBusMessage("delete"));
await using (var destructive = client.CreateReceiver("orders", new ServiceBusReceiverOptions {
    ReceiveMode = ServiceBusReceiveMode.ReceiveAndDelete
}))
{
    var deleted = await destructive.ReceiveMessageAsync(TimeSpan.FromSeconds(5));
    if (deleted?.Body.ToString() != "delete") throw new Exception("Unexpected delivery");
}

await using var check = client.CreateReceiver("orders");
if (await check.ReceiveMessageAsync(TimeSpan.FromSeconds(1)) != null)
    throw new Exception("ReceiveAndDelete redelivered a message");
await check.CloseAsync().WaitAsync(TimeSpan.FromSeconds(5));
Console.WriteLine(".NET: invalid key rejected, localhost, IPv4, TTL, renewal, abandon, DLQ and ReceiveAndDelete passed");

if (args.Length == 2 && args[1] == "--matrix")
{
    var wait = TimeSpan.FromSeconds(5);
    await using var events = client.CreateSender("events");
    await events.SendMessageAsync(new ServiceBusMessage("created") { MessageId = "event-1" });
    await using var billing = client.CreateReceiver("events", "billing");
    var copy = await billing.ReceiveMessageAsync(wait);
    if (copy?.MessageId != "event-1" || copy.Body.ToString() != "created")
        throw new Exception("Unexpected billing event");
    await billing.DeadLetterMessageAsync(copy, "Review");
    await using var audit = client.CreateReceiver("events", "audit");
    var item = await audit.ReceiveMessageAsync(wait);
    if (item?.MessageId != "event-1" || item.Body.ToString() != "created" || item.DeliveryCount != 1)
        throw new Exception("Unexpected audit event");
    await audit.CompleteMessageAsync(item);
    await using var letters = client.CreateReceiver("events", "billing",
        new ServiceBusReceiverOptions { SubQueue = SubQueue.DeadLetter });
    var letter = await letters.ReceiveMessageAsync(wait);
    if (letter?.MessageId != "event-1" || letter.Body.ToString() != "created" || letter.DeadLetterReason != "Review")
        throw new Exception("Unexpected billing dead letter");
    await letters.CompleteMessageAsync(letter);
    await using var auditLetters = client.CreateReceiver("events", "audit",
        new ServiceBusReceiverOptions { SubQueue = SubQueue.DeadLetter });
    foreach (var target in new[] { billing, audit, letters, auditLetters })
        if (await target.ReceiveMessageAsync(TimeSpan.FromMilliseconds(500)) != null)
            throw new Exception($"Unexpected extra message in {target.EntityPath}");
}
