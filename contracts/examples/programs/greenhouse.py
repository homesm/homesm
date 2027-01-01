"""A greenhouse of one's own on HomeSM's MQTT broker (docs/adding-your-own.md)."""
import json, os
import paho.mqtt.client as mqtt  # pip install paho-mqtt (version 2)

CONFIG = {
  "device": {"identifiers": ["greenhouse"], "name": "Greenhouse", "manufacturer": "Me", "model": "greenhouse.py"},
  "origin": {"name": "greenhouse.py"},
  "availability_topic": "greenhouse/status",
  "components": {
    "temperature": {"platform": "sensor", "unique_id": "greenhouse_temperature", "name": "Temperature", "device_class": "temperature", "unit_of_measurement": "°C", "state_topic": "greenhouse/temperature"},
    "pump": {"platform": "switch", "unique_id": "greenhouse_pump", "name": "Pump", "state_topic": "greenhouse/pump", "command_topic": "greenhouse/pump/set"},
    "target": {"platform": "number", "unique_id": "greenhouse_target", "name": "Target", "min": 5, "max": 35, "step": 0.5, "state_topic": "greenhouse/target", "command_topic": "greenhouse/target/set"},
    "mode": {"platform": "select", "unique_id": "greenhouse_mode", "name": "Mode", "options": ["auto", "manual", "off"], "state_topic": "greenhouse/mode", "command_topic": "greenhouse/mode/set"},
    "note": {"platform": "text", "unique_id": "greenhouse_note", "name": "Note", "max": 100, "state_topic": "greenhouse/note", "command_topic": "greenhouse/note/set"},
    "water": {"platform": "button", "unique_id": "greenhouse_water", "name": "Water now", "command_topic": "greenhouse/water/press"}
  }
}
STATE = {"greenhouse/temperature": "21.5", "greenhouse/pump": "OFF", "greenhouse/target": "22", "greenhouse/mode": "auto", "greenhouse/note": "Tomatoes"}

def on_connect(client, userdata, flags, reason, properties):
    if reason.is_failure:  # a wrong password or name: paho tries again and again
        print("not connected:", reason); return
    client.publish("homeassistant/device/greenhouse/config", json.dumps(CONFIG), retain=True)
    for topic, value in STATE.items():
        client.publish(topic, value, retain=True)
    client.publish("greenhouse/status", "online", retain=True)
    client.subscribe([("greenhouse/+/set", 0), ("greenhouse/water/press", 0)])

def on_message(client, userdata, message):
    value = message.payload.decode()
    print("command:", message.topic, value)  # one line for each command
    if message.topic == "greenhouse/water/press":
        return  # your own code here: water the plants
    topic = message.topic.removesuffix("/set")
    if topic in STATE:  # your own code here: set the pump, the heating ...
        STATE[topic] = value
        client.publish(topic, value, retain=True)

client = mqtt.Client(mqtt.CallbackAPIVersion.VERSION2, client_id="greenhouse")
client.username_pw_set("greenhouse", os.environ["GREENHOUSE_PASSWORD"])
client.will_set("greenhouse/status", "offline", retain=True)
client.on_connect, client.on_message = on_connect, on_message
client.connect(os.environ["HOMESM_HOST"], int(os.environ.get("HOMESM_PORT", "1883")))
client.loop_forever()
