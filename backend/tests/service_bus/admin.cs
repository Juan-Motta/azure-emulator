#:property PublishAot=false
#:package Azure.Messaging.ServiceBus@7.21.0
using Azure.Messaging.ServiceBus.Administration;
using Azure.Messaging.ServiceBus;

var port = args.Length > 0 ? int.Parse(args[0]) : 5300;
var admin = new ServiceBusAdministrationClient(
    $"Endpoint=sb://localhost:{port};SharedAccessKeyName=RootManageSharedAccessKey;" +
    "SharedAccessKey=SAS_KEY_VALUE;UseDevelopmentEmulator=true;",
    new ServiceBusAdministrationClientOptions { Retry = { MaxRetries = 0 } });

if (args.Length >= 2 && args[1] == "topics")
{
    const string topic = "events";
    await admin.CreateTopicAsync(topic);
    await using var bus = new ServiceBusClient(
        "Endpoint=sb://localhost;SharedAccessKeyName=RootManageSharedAccessKey;" +
        "SharedAccessKey=SAS_KEY_VALUE;UseDevelopmentEmulator=true;",
        new ServiceBusClientOptions { RetryOptions = { MaxRetries = 0 } });
    await using var sender = bus.CreateSender(topic);
    await sender.SendMessageAsync(new ServiceBusMessage("before"));
    await admin.CreateSubscriptionAsync(topic, "audit");
    await admin.CreateSubscriptionAsync(topic, "billing");
    var topics = new List<string>();
    await foreach (var t in admin.GetTopicsAsync()) topics.Add(t.Name);
    var subscriptions = new List<string>();
    await foreach (var sub in admin.GetSubscriptionsAsync(topic)) subscriptions.Add(sub.SubscriptionName);
    if (!topics.Contains(topic) || !subscriptions.Order().SequenceEqual(new[] { "audit", "billing" }))
        throw new Exception("Unexpected topic or subscription list");
    if ((await admin.GetTopicAsync(topic)).Value.Name != topic ||
        (await admin.GetSubscriptionAsync(topic, "audit")).Value.SubscriptionName != "audit")
        throw new Exception("Unexpected entity");
    await sender.SendMessageAsync(new ServiceBusMessage("dotnet") { MessageId = "event-1" });
    await using var audit = bus.CreateReceiver(topic, "audit");
    var copy = await audit.ReceiveMessageAsync(TimeSpan.FromSeconds(4));
    if (copy?.MessageId != "event-1") throw new Exception("Unexpected audit copy");
    await audit.RenewMessageLockAsync(copy);
    await audit.CompleteMessageAsync(copy);
    Console.WriteLine(".NET: topic administration, publish and audit completion passed");
    return;
}
if (args.Length >= 2 && args[1] == "delete-topics")
{
    await admin.DeleteSubscriptionAsync("events", "billing");
    if ((await admin.SubscriptionExistsAsync("events", "billing")).Value)
        throw new Exception("Subscription survived delete");
    await admin.DeleteTopicAsync("events");
    if ((await admin.TopicExistsAsync("events")).Value) throw new Exception("Topic survived delete");
    return;
}

const string queue = "phase-two";
if (args.Length < 2 || args[1] == "create")
{
    if ((await admin.CreateQueueAsync(queue)).Value.Name != queue)
        throw new Exception("Create failed");
    try
    {
        await admin.CreateQueueAsync(queue);
        throw new Exception("Duplicate create succeeded");
    }
    catch (ServiceBusException ex) when (ex.Reason == ServiceBusFailureReason.MessagingEntityAlreadyExists) { }
}
if ((await admin.GetQueueAsync(queue)).Value.Name != queue)
    throw new Exception("Get failed");
var names = new List<string>();
await foreach (var item in admin.GetQueuesAsync()) names.Add(item.Name);
if (!names.Contains(queue) || !names.Contains("orders")) throw new Exception("List failed");
// In the isolated restart scenario only, enqueue with the data-plane SDK.
if (args.Length == 3 && args[1] == "create")
{
    await using var bus = new ServiceBusClient(
        $"Endpoint=sb://localhost:{int.Parse(args[2])};SharedAccessKeyName=RootManageSharedAccessKey;" +
        "SharedAccessKey=SAS_KEY_VALUE;UseDevelopmentEmulator=true;",
        new ServiceBusClientOptions { RetryOptions = { MaxRetries = 0 } });
    await using var sender = bus.CreateSender(queue);
    await sender.SendMessageAsync(new ServiceBusMessage("dotnet") { MessageId = "dotnet-1" });
}
if (args.Length < 2 || args[1] == "delete")
{
    await admin.DeleteQueueAsync(queue);
    if ((await admin.QueueExistsAsync(queue)).Value) throw new Exception("Delete failed");
}
Console.WriteLine(".NET administration: " + string.Join(", ", names));
