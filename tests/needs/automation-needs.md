# Automation needs

This list collects real-world home automation needs of ordinary households. It is test material for the HomeSM rule format and the rule editor: for every line we should be able to write a rule, and a non-technical person should be able to build it in the editor. The list was collected on 2026-11-06 by reading public sources: the "most useful automation" threads and the most-viewed Blueprints Exchange topics on the Home Assistant community forum, SmartThings and Homey community threads, openHAB rule templates, Google Home example scripts and help pages, Apple Home support pages, idea lists from vendors (Control4, Selora recipes, the SmartThings blog) and a few personal blogs. Reddit could only be read through search summaries and mirrors. Every line is a paraphrase in plain words, not a quote. Numbers (times, temperatures, minutes) are typical values chosen to make the need concrete. The Source column points to a page where this kind of automation appears.

Feature tags say what the rule format must be able to express. Most come from the agreed list (value-change, threshold, duration, time, sun, schedule, presence, event, wait-until, wait-timeout, branch, repeat, parallel, variable, scene, notify, notify-action, counter, math, compare-two-values, history, calendar, weather, restart-mode, queued-mode, group-target, any-or-all, state-persists, delay-cancel, other). Four extra tags were added because they came up often and did not fit the list:

- `delay`: do something later inside the same rule ("then dim to 50 % after two minutes").
- `fade`: a gradual change over minutes (sunrise light, slow curtains).
- `random`: random times or random choice (presence simulation).
- `mode`: a house-wide mode such as Home, Away, Night, Holiday, Guest or Party that other rules read or set.

How the main tags are used here: `value-change` is a device changing state (motion, door, on/off); `duration` is a state that must hold "for N minutes"; `time` is a clock time or time window; `schedule` is days of the week, seasons or a repeating interval; `presence` is people (or pets with trackers) being home, away, arriving or leaving; `event` is a momentary action such as a button press, doorbell, NFC tag or alarm clock; `scene` includes "put things back as they were"; `history` means the rule looks back in time ("not opened since 18:00", "hours of run time"); `group-target` means acting on a set of devices ("all lights downstairs").

## Lighting

| # | Need | Features | Source |
|---|---|---|---|
| N001 | Turn the hall light on at 30 % when motion is detected at night, and off two minutes after the motion stops. | `value-change` `time` `duration` `restart-mode` | https://community.home-assistant.io/t/sensor-light-motion-sensor-door-sensor-sun-elevation-lux-value-scenes-time-light-control-device-tracker-night-lights/481048 |
| N002 | Turn the living-room lamps on half an hour before sunset. | `sun` | https://smarthomescene.com/blog/20-home-assistant-automations-for-beginners/ |
| N003 | Turn the porch light on at sunset and off at sunrise. | `sun` | https://community.smartthings.com/t/list-out-your-smartthings-automations/46950 |
| N004 | Turn the garden lights on at sunset and off at midnight. | `sun` `time` | https://community.smartthings.com/t/list-out-your-smartthings-automations/46950 |
| N005 | Only switch the lights on with motion when the room is actually dark, judged by a light sensor. | `value-change` `threshold` | https://community.home-assistant.io/t/turn-on-light-switch-scene-script-or-group-based-on-motion-illuminance-sun-more-conditions/257085 |
| N006 | Use a different brightness for the motion lights depending on the time: 80 % from sunset to 22:00, 30 % from 22:00 until sunrise. | `value-change` `sun` `time` `branch` | https://community.smartthings.com/t/list-out-your-smartthings-automations/46950 |
| N007 | Turn the toilet light on when its door opens and off ten seconds after the door closes. | `value-change` `duration` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=4 |
| N008 | Turn the pantry light on when someone walks in and off half a minute after they leave. | `value-change` `duration` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=4 |
| N009 | Turn the wardrobe light on when its door opens and off when it closes, and off anyway if the door has been left open for ten minutes. | `value-change` `duration` | https://community.smartthings.com/t/list-out-your-smartthings-automations/46950 |
| N010 | Keep the office light on as long as a presence sensor sees someone, even when they sit still, and turn it off five minutes after the room is empty. | `value-change` `duration` | https://selorahomes.com/recipes/lighting/presence-room-lighting/ |
| N011 | If someone switches the hallway light on by hand, turn it off again after one hour. | `value-change` `duration` | https://community.home-assistant.io/t/manual-light-control-with-auto-off/688273 |
| N012 | Change the colour of the lights through the day: neutral white by day, warmer from 20:00 and warmest from 22:00, but only change lights that are already on. | `time` `branch` `group-target` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=6 |
| N013 | Keep two lamps in step: when either one is switched on or off, do the same to the other. | `value-change` `other` | https://community.home-assistant.io/t/synchronize-the-on-off-state-of-2-entities/259010 |
| N014 | While the sun is up, check every 15 minutes and brighten the hallway lights when daylight is below 150 lux, or dim them when it is above 800 lux. | `schedule` `sun` `threshold` `branch` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=6 |
| N015 | Turn the entrance light on at 80 % when the front door opens after sunset. | `value-change` `sun` | https://smarthomescene.com/blog/20-home-assistant-automations-for-beginners/ |
| N016 | At 22:30, dim the bedside lamps to reading level and turn every other light in the house off. | `time` `group-target` `scene` | https://control4.com/blog/78-home-automation-ideas |
| N017 | At bedtime, turn the nursery ceiling light on, then switch over to the fairy lights 30 minutes later. | `time` `delay` | https://community.home-assistant.io/t/share-your-favourite-or-most-useful-automations/20909 |
| N018 | At night, cap any light that someone switches on at 20 % so nobody is dazzled. | `value-change` `time` `other` | https://control4.com/blog/78-home-automation-ideas |
| N019 | When someone gets up at night, light a dim path from the bedroom to the bathroom, and fade it out once they are back. | `value-change` `time` `group-target` `fade` `duration` | https://blog.smartthings.com/roundups/make-school-nights-easier-with-a-kid-friendly-smart-home/ |
| N020 | At the kids' bedtime, fade their lights down slowly over ten minutes instead of switching them off at once. | `time` `fade` | https://www.makeuseof.com/ways-to-make-smart-home-child-friendly/ |
| N021 | Turn the Christmas lights on at sunset, down to 50 % at 22:00 and off at midnight. | `sun` `time` | https://developers.home.google.com/automations/example-scripts |
| N022 | Run the Christmas tree lights at their daily times, but only between 1 December and 6 January. | `time` `schedule` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543 |
| N023 | Light a red lamp outside the office door while my webcam is in use. | `value-change` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=7 |
| N024 | When I press "all off" in the living room, light the TV strip green if the front door is locked and red if it is not. | `event` `branch` `group-target` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=6 |
| N025 | Switch the outdoor mood lights on when the light sensor says it has been dark for ten minutes, and off when it has been light for ten minutes. | `threshold` `duration` `group-target` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=6 |
| N026 | Turn off the lights in any room where nobody has moved for two hours. | `value-change` `duration` `group-target` | https://community.smartthings.com/t/list-out-your-smartthings-automations/46950 |
| N027 | If I switch the TV-room light on by hand, stop the motion rule from turning it off until I switch it off myself. | `value-change` `variable` `branch` | https://community.home-assistant.io/t/sensor-light-motion-sensor-door-sensor-sun-elevation-lux-value-scenes-time-light-control-device-tracker-night-lights/481048 |
| N028 | Wake me with a sunrise: starting 30 minutes before my phone alarm, raise the bedroom lights slowly from 1 % to full. | `time` `math` `fade` `other` | https://community.home-assistant.io/t/wake-up-light-alarm-with-sunrise-effect/255193 |
| N029 | Show which outdoor motion sensor went off by the colour of a lamp in the living room. | `value-change` `any-or-all` `variable` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=7 |

## Presence and arriving or leaving

| # | Need | Features | Source |
|---|---|---|---|
| N030 | When the last person leaves home, turn off all lights, the TV and the smart plugs. | `presence` `any-or-all` `group-target` | https://smarthomescene.com/blog/20-home-assistant-automations-for-beginners/ |
| N031 | When the first person comes home after dark, turn on the hall and living-room lights. | `presence` `any-or-all` `sun` | https://developers.home.google.com/automations/example-scripts |
| N032 | When I arrive home, unlock the front door only if it is locked, and turn the porch light on if it is dark. | `presence` `branch` `sun` | https://selorahomes.com/recipes/security/unlock-on-arrival/ |
| N033 | Open the garage door when my car comes near, but only if my phone is also connected to the car's Bluetooth. | `presence` `value-change` `any-or-all` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543 |
| N034 | Announce on the kitchen speaker when a family member is about 300 metres from home. | `presence` `threshold` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=6 |
| N035 | When I leave work, announce at home what time I will probably arrive. | `presence` `notify` `other` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=3 |
| N036 | Send a message naming who has just arrived home. | `presence` `variable` `notify` | https://smarthomescene.com/blog/20-home-assistant-automations-for-beginners/ |
| N037 | Start the robot vacuum when the last person leaves, and send it back to its base when someone comes home. | `presence` `any-or-all` | https://developers.home.google.com/automations/example-scripts |
| N038 | If I leave home while a window is still open, tell me which window it is. | `presence` `any-or-all` `variable` `notify` | https://mkuthan.github.io/blog/2024/12/08/home-assistant-automations |
| N039 | If a light has been on for ten minutes while nobody is home, notify me with a button that switches everything off. | `presence` `any-or-all` `duration` `notify-action` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=6 |
| N040 | Set the house to Away when all phones have left and back to Home when one returns, so that other rules can check the mode. | `presence` `any-or-all` `mode` `variable` | https://community.smartthings.com/t/list-out-your-smartthings-automations/46950 |
| N041 | When my phone goes on the charger after 22:30, switch the house to Night mode. | `value-change` `time` `mode` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543 |
| N042 | When the kids leave, turn off the lights in their rooms; when a teenager comes home, switch the sockets in their room back on. | `presence` `branch` `group-target` | https://community.smartthings.com/t/list-out-your-smartthings-automations/46950 |
| N043 | When one of us leaves but the other is still at home, only close the garage and lock the doors. | `presence` `any-or-all` `branch` | https://community.smartthings.com/t/list-out-your-smartthings-automations/46950 |
| N044 | On arrival before sunset just disarm the alarm and unlock, but after sunset also turn the entrance lights on. | `presence` `sun` `branch` | https://community.smartthings.com/t/list-out-your-smartthings-automations/46950 |
| N045 | Tell me if I am home but my bike or car is not (both carry a Bluetooth tag). | `presence` `any-or-all` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=2 |
| N046 | Send a message when a family member reaches school or work. | `presence` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=6 |
| N047 | On cold workdays, start heating the car so it is warm when I reach it after leaving the office. | `presence` `schedule` `threshold` `math` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=2 |
| N048 | Show the shopping list on my phone when I arrive at the supermarket. | `presence` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=6 |
| N049 | While guest mode is on, keep the heating at comfort temperature even when none of our phones is home. | `variable` `mode` `presence` `branch` | https://community.home-assistant.io/t/advanced-heating-control/469873 |
| N050 | Only treat someone as gone after their phone has been away for ten minutes, to avoid false departures. | `presence` `duration` | https://community.openhab.org/t/debounce-5-2-0-0-5-9-9-9/169708 |
| N051 | When someone arrives home, play soft music in the living room unless the TV is already on. | `presence` `branch` | https://community.smartthings.com/t/list-out-your-smartthings-automations/46950 |
| N052 | When I enter my own code on the door lock, turn on my favourite lights and music; other family members' codes start their own settings. | `event` `variable` `branch` `scene` | https://control4.com/blog/78-home-automation-ideas |

## Heating, cooling and air

| # | Need | Features | Source |
|---|---|---|---|
| N053 | Turn the heating off in a room when its window has been open for two minutes, and put it back to its previous setting once all windows are closed. | `value-change` `duration` `any-or-all` `scene` | https://community.home-assistant.io/t/window-open-climate-off/257293 |
| N054 | Set the thermostat to 16 °C when everyone leaves and to 21 °C when someone comes home. | `presence` `any-or-all` | https://smarthomescene.com/blog/20-home-assistant-automations-for-beginners/ |
| N055 | Start heating the bathroom 30 minutes before my phone alarm goes off. | `time` `math` `other` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=2 |
| N056 | Run the bathroom fan when humidity jumps quickly during a shower, and stop it when humidity is back near where it was before the shower. | `threshold` `history` `variable` `math` | https://community.home-assistant.io/t/bathroom-humidity-exhaust-fan/509992 |
| N057 | Switch the bedroom fan on above 26 °C and off again below 24 °C. | `threshold` `branch` | https://smarthomescene.com/blog/20-home-assistant-automations-for-beginners/ |
| N058 | Turn on the dehumidifier above 60 % humidity and the humidifier below 40 %. | `threshold` `branch` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=2 |
| N059 | Heat to 21 °C from 6:00 on workdays and from 8:00 at weekends, and drop to 18 °C at night. | `schedule` `time` | https://community.home-assistant.io/t/advanced-heating-control/469873 |
| N060 | Never let any room drop below 7 °C, even when the heating is set to off or we are on holiday. | `threshold` `other` | https://community.home-assistant.io/t/advanced-heating-control/469873 |
| N061 | If it is cooler outside than inside, the house is above 24 °C and some windows are open, run the whole-house fan instead of the air conditioner. | `compare-two-values` `threshold` `any-or-all` | https://community.smartthings.com/t/list-out-your-smartthings-automations/46950 |
| N062 | Tell us on the speaker to open the windows when it is cooler outside than inside, and to close them when rain starts. | `compare-two-values` `weather` `branch` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=2 |
| N063 | When CO2 in the bedroom goes above 1000 ppm, turn on the ventilation and let me know. | `threshold` `notify` | https://docs.everythingsmart.io/s/products/doc/smartthings-automation-examples-for-epl-kABVGkQniP |
| N064 | Run the air purifier on high when the air quality is poor, and back on auto once it is good again. | `threshold` `branch` | https://developers.home.google.com/automations/example-scripts |
| N065 | Switch the thermostat between heating, off and cooling depending on the outdoor temperature. | `threshold` `branch` | https://community.smartthings.com/t/list-out-your-smartthings-automations/46950 |
| N066 | Lower the heating in any room that has had nobody in it for two hours. | `value-change` `duration` `group-target` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=2 |
| N067 | Pause the ventilation system while we are cooking so the smell stays in the kitchen. | `value-change` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543 |
| N068 | Warm the house an hour before our usual wake-up time and turn it back down three hours later, but only when we are home. | `time` `math` `presence` `delay` | https://mkuthan.github.io/blog/2024/12/08/home-assistant-automations |
| N069 | When someone showers on a cold day, turn the towel heater on for an hour. | `threshold` `any-or-all` `delay` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=6 |
| N070 | Raise the ceiling fan speed step by step as the room gets warmer than the thermostat setting, and lower it as the room cools. | `compare-two-values` `math` `branch` | https://community.home-assistant.io/t/temperature-control-fan-ceiling-fan-mode/515861 |
| N071 | Turn the bathroom floor heating on early in the morning, but only when it is cold. | `time` `threshold` | https://control4.com/blog/78-home-automation-ideas |
| N072 | Run the basement fan only when the outside air is drier than the inside air, comparing the dew points. | `compare-two-values` `math` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=2 |
| N073 | Switch the dehumidifier off whenever the heat-pump water heater in the same room is running. | `value-change` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=2 |
| N074 | Party mode: hold a comfortable temperature whatever the schedule says, until I turn party mode off. | `variable` `mode` `state-persists` | https://community.home-assistant.io/t/advanced-heating-control/469873 |
| N075 | Use the school holiday calendar to choose between the school-day heating schedule and the holiday one. | `calendar` `schedule` `branch` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=5 |
| N076 | Turn the office heater on when someone is in the office and it is below 19 °C, and off when they leave. | `value-change` `threshold` `any-or-all` | https://community.smartthings.com/t/list-out-your-smartthings-automations/46950 |
| N077 | Stop the bathroom fan after 25 minutes, and start the 25 minutes again each time the light is switched on. | `value-change` `delay` `restart-mode` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=5 |
| N078 | Run the toilet fan while the light is on and for five more minutes after it goes off, unless the light comes back on. | `value-change` `duration` `delay-cancel` | https://community.home-assistant.io/t/toilet-exhaust-fan-time-delay-trigger-wait-time-time/478954 |

## Covers and blinds

| # | Need | Features | Source |
|---|---|---|---|
| N079 | Open the bedroom blinds at 7:00 on workdays and at 9:00 at weekends and on public holidays. | `schedule` `calendar` | https://community.home-assistant.io/t/cover-control-automation-cca-intelligent-automation-for-blinds-awnings-shutters-calendar-sun-shading-force-functions/680539 |
| N080 | Close all the blinds 30 minutes after sunset. | `sun` `group-target` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=7 |
| N081 | Close the south blinds to 20 % when strong sun has been on the window for ten minutes between 10:00 and 18:00, and open them when the sun has gone. | `threshold` `duration` `time` `branch` | https://smarthomescene.com/blog/20-home-assistant-automations-for-beginners/ |
| N082 | On hot, bright days, close the shades as the sun climbs and open them again as it goes down. | `sun` `threshold` `weather` | https://selorahomes.com/recipes/outdoors/shades-by-sun-and-heat/ |
| N083 | Never close the blind in front of an open terrace door, so nobody is locked out. | `value-change` `branch` | https://community.home-assistant.io/t/cover-control-automation-cca-intelligent-automation-for-blinds-awnings-shutters-calendar-sun-shading-force-functions/680539 |
| N084 | When a window is tilted open, move its shutter to an airing position, and back to where it was when the window closes. | `value-change` `variable` `scene` | https://community.home-assistant.io/t/cover-control-automation-cca-intelligent-automation-for-blinds-awnings-shutters-calendar-sun-shading-force-functions/680539 |
| N085 | Pull the awning in when the wind gets strong or it starts to rain. | `threshold` `weather` `any-or-all` | https://community.home-assistant.io/t/cover-control-automation-cca-intelligent-automation-for-blinds-awnings-shutters-calendar-sun-shading-force-functions/680539 |
| N086 | If I move a blind by hand, leave it alone for two hours before the automatic control takes over again, even if the system restarts in between. | `value-change` `variable` `duration` `state-persists` | https://community.home-assistant.io/t/cover-control-automation-cca-intelligent-automation-for-blinds-awnings-shutters-calendar-sun-shading-force-functions/680539 |
| N087 | As part of the wake-up scene, open the curtains slowly while the lights come up and the heating starts. | `time` `fade` `parallel` `scene` | https://control4.com/blog/78-home-automation-ideas |
| N088 | When the TV is turned on after dark, lower the living-room blind and dim the light to 5 %. | `value-change` `sun` `scene` | https://developers.home.google.com/automations/example-scripts |
| N089 | Open the living-room blinds the first time someone moves in the hallway between 5:00 and 12:00, but only once a day. | `value-change` `time` `variable` | https://developers.home.google.com/automations/example-scripts |
| N090 | Close the bathroom blind while someone is showering and open it again afterwards. | `threshold` `value-change` `scene` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=5 |
| N091 | When the living-room blinds close in the evening, run the Good Night scene. | `value-change` `scene` | https://support.apple.com/en-us/102313 |
| N092 | Move every blind in the house at the same time from one button, not one after another. | `event` `group-target` `parallel` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=5 |
| N093 | Keep the bedroom blinds closed in the morning when the "sleep in" switch is on. | `variable` `branch` `time` | https://community.home-assistant.io/t/cover-control-automation-cca-intelligent-automation-for-blinds-awnings-shutters-calendar-sun-shading-force-functions/680539 |
| N094 | Close the roof window shutters when the UV level is high and the room is already warm. | `threshold` `any-or-all` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=2 |
| N095 | Raise the outside blinds when frost is coming so they cannot freeze shut. | `weather` `threshold` | https://community.home-assistant.io/t/cover-control-automation-cca-intelligent-automation-for-blinds-awnings-shutters-calendar-sun-shading-force-functions/680539 |

## Security, doors and locks

| # | Need | Features | Source |
|---|---|---|---|
| N096 | Lock all doors at 23:00, but if a door is still open, wait and lock it as soon as it closes. | `time` `any-or-all` `wait-until` | https://selorahomes.com/recipes/security/auto-lock-at-night/ |
| N097 | Lock the front door again five minutes after it was unlocked, as long as it is closed. | `value-change` `duration` `delay-cancel` | https://community.smartthings.com/t/list-out-your-smartthings-automations/46950 |
| N098 | When there is motion while the alarm is armed, send a notification with a camera picture. | `value-change` `mode` `notify` `other` | https://community.home-assistant.io/t/send-camera-snapshot-notification-on-motion/254565 |
| N099 | When the driveway camera sees a person, send me a picture with a button that opens the live view. | `value-change` `notify-action` | https://community.home-assistant.io/t/frigate-mobile-app-notifications-2-0/559732 |
| N100 | Give camera alerts a "Snooze 5 min" button that mutes them for five minutes, for example while I work in the garden. | `notify-action` `variable` `delay` | https://mkuthan.github.io/blog/2024/12/08/home-assistant-automations |
| N101 | If the garage door has been open for five minutes, notify me with "Close it" and "Leave it open" buttons. | `value-change` `duration` `notify-action` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=6 |
| N102 | Close the garage door after ten minutes, unless there is motion in the garage. | `value-change` `duration` `delay-cancel` | https://control4.com/blog/78-home-automation-ideas |
| N103 | Tell me if the garage door is still open 30 minutes after sunset. | `sun` `value-change` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=2 |
| N104 | When the doorbell rings, show the camera picture on the TVs and announce it on the speakers at the same time. | `event` `notify` `parallel` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543 |
| N105 | If someone rings the doorbell or moves on the porch while nobody is home, play barking dog sounds inside. | `event` `value-change` `presence` `any-or-all` | https://community.smartthings.com/t/list-out-your-smartthings-automations/46950 |
| N106 | When the alarm is armed and a door or window opens, have the speakers say which one it was. | `value-change` `mode` `any-or-all` `variable` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=7 |
| N107 | Notify me if any door is unlocked while we are away. | `value-change` `presence` `any-or-all` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=4 |
| N108 | Text me when someone crosses the light beam across the driveway. | `event` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=4 |
| N109 | If the smoke alarm goes off, turn every light on at full brightness, close the fire door and notify everyone. | `value-change` `group-target` `parallel` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=2 |
| N110 | If the carbon monoxide alarm goes off, phone me and my partner. | `value-change` `notify` `other` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543 |
| N111 | While we are on holiday, replay the lights we actually used at the same time a week earlier. | `mode` `history` | https://community.home-assistant.io/t/vacation-lighting-replay-historical-lighting/282435 |
| N112 | While we are away in the evening, switch random lights on and off so the house looks lived in. | `mode` `sun` `random` `repeat` | https://community.openhab.org/t/presence-simulation-5-2-0-0-5-9-9-9/169742 |
| N113 | Turn the cameras' person detection on when we leave and off when we are back, but keep it on at night even when we are home. | `presence` `mode` `branch` | https://mkuthan.github.io/blog/2024/12/08/home-assistant-automations |
| N114 | When my watch starts sleep tracking, arm the alarm in home mode and turn off the lights, then the bedroom lamps a minute later. | `event` `mode` `delay` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543 |
| N115 | Unlock the front door when I hold my phone against an NFC tag at the door. | `event` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=4 |
| N116 | When a guest code is used on the lock, tell me which guest has arrived. | `event` `variable` `notify` | https://control4.com/blog/78-home-automation-ideas |
| N117 | On weekdays between 9:00 and 18:00, when we are normally out, tell both of us if any sensor in the house notices movement. | `value-change` `any-or-all` `schedule` `notify` | https://developers.home.google.com/automations/example-scripts |
| N118 | Do not let the garage door close while the car's tailgate is open. | `value-change` `branch` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=2 |
| N119 | Lock the sliding doors at night and unlock them in the morning. | `time` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=4 |
| N120 | Lock the house doors three minutes after the garage door closes when we drive away. | `value-change` `presence` `delay` | https://control4.com/blog/78-home-automation-ideas |

## Notifications and reminders

| # | Need | Features | Source |
|---|---|---|---|
| N121 | The evening before bin day, remind us which bin goes out, using the waste collection calendar. | `calendar` `time` `variable` `notify` | https://mkuthan.github.io/blog/2024/12/08/home-assistant-automations |
| N122 | On bin evening, if the garden gate has not opened since 18:00, send another reminder at 20:00. | `time` `history` `branch` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=3 |
| N123 | Tell me when any door or window has been open for more than ten minutes, and say which one. | `any-or-all` `duration` `variable` `notify` | https://community.home-assistant.io/t/contact-sensor-door-or-window-left-open-notification/652571 |
| N124 | Repeat a spoken reminder every ten minutes to empty the washing machine, until its door has been opened. | `value-change` `repeat` `wait-until` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=5 |
| N125 | One press on the kitchen button announces "dinner in ten minutes" on all speakers and flashes a light. | `event` `notify` `parallel` `group-target` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543 |
| N126 | When I turn off my morning alarm, read out today's calendar, the weather and the commute time. | `event` `calendar` `weather` `notify` | https://support.google.com/googlehome/answer/7029585?hl=en |
| N127 | On school mornings, play a five-minute countdown on the speakers before the kids have to leave. | `schedule` `repeat` `counter` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543 |
| N128 | Before the dog's walk, tell me whether rain is expected and how likely it is. | `time` `weather` `variable` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543 |
| N129 | Send a severe weather warning to all phones when the weather service issues one. | `weather` `notify` | https://selorahomes.com/recipes/safety/tornado-alert-pack/ |
| N130 | Only make announcements on speakers in rooms where someone is, and stay silent at night. | `value-change` `time` `group-target` `branch` | https://community.smartthings.com/t/list-out-your-smartthings-automations/46950 |
| N131 | Send household notifications only to the people who are at home. | `presence` `group-target` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=7 |
| N132 | Tell me when a parcel has been left at the front door. | `value-change` `notify` | https://developers.home.google.com/automations/example-scripts |
| N133 | Read out family birthdays from the calendar in the morning. | `calendar` `time` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=5 |
| N134 | Flash the kitchen lights when the kitchen timer runs out, then put them back as they were. | `event` `repeat` `scene` | https://community.smartthings.com/t/list-out-your-smartthings-automations/46950 |
| N135 | A "quiet hours" switch silences all chimes and spoken announcements except alarms, and brings them back when it is switched off. | `variable` `mode` `branch` | https://selorahomes.com/recipes/comfort/baby-sleep-quiet-hours/ |
| N136 | Email me when the price at my usual fuel station jumps by 25 cents or more. | `value-change` `math` `variable` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=5 |
| N137 | At 22:00, remind me if the TV and its power strip are still on. | `time` `branch` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=5 |
| N138 | Notify me when the letterbox flap opens. | `value-change` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=7 |
| N139 | If nobody taps "OK" on a water leak alert within five minutes, alert my partner as well. | `notify-action` `wait-timeout` `branch` `notify` | https://community.home-assistant.io/t/notifications-actionable-mobile-notifications-script-with-optional-timeout-feature-and-camera-snapshots-works-with-ios-android/551552 |
| N140 | On workday mornings, tell me how long the drive to work will take right now. | `schedule` `notify` `other` | https://community.openhab.org/t/driving-time-and-distance-using-google-maps-5-2-0-0-5-9-9-9/170195 |

## Energy and power

| # | Need | Features | Source |
|---|---|---|---|
| N141 | Heat the water tank when the solar panels have been exporting more than 2 kW for ten minutes, and stop when the surplus is gone or the water is hot. | `threshold` `duration` `any-or-all` `branch` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=5 |
| N142 | Charge the car when the solar panels produce more than the house uses, and stop when they produce less. | `compare-two-values` `math` `duration` | https://selorahomes.com/recipes/energy/solar-surplus-ev-charging/ |
| N143 | Heat the water during the three cheapest hours in a row, according to the next day's electricity prices. | `math` `schedule` `other` | https://community.home-assistant.io/t/water-heater-ev-charger-mower-charging-nord-pool-price-based-blueprints/1021428 |
| N144 | When the dishwasher is switched on, hold it and let it start at the cheapest hour before 6:00. | `value-change` `math` `wait-until` `other` | https://community.home-assistant.io/t/any-good-ideas-are-welcome-nordpool-energy-price-per-hour/34646 |
| N145 | Warn me if the house has been using more than 3 kW for ten minutes. | `threshold` `duration` `notify` | https://selorahomes.com/recipes/energy/high-energy-usage-alert/ |
| N146 | Switch off non-essential devices when the total power goes above our limit, so the main fuse does not trip. | `threshold` `group-target` | https://community.home-assistant.io/t/share-your-favourite-or-most-useful-automations/20909 |
| N147 | Turn the phone charger off when the phone battery reaches 80 %. | `threshold` | https://community.home-assistant.io/t/turn-off-phone-charging-after-the-phone-is-charged/253939 |
| N148 | When the power goes out, notify every phone, and when it comes back, remind me to switch the big appliances back on. | `value-change` `notify` `wait-until` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=5 |
| N149 | Text me when the home battery drops to 40 %, and switch the car charger off while the house runs on the battery. | `threshold` `value-change` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=4 |
| N150 | Cut the power to the TV, game console and speakers at 1:00 at night to stop standby use. | `time` `group-target` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543 |
| N151 | Charge the car during the cheap night tariff, or at any time when there is solar surplus. | `time` `threshold` `any-or-all` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=2 |
| N152 | Send me the electricity and water meter readings on the first day of every month. | `schedule` `history` `notify` | https://community.openhab.org/t/meter-reading-5-2-0-0-5-9-9-9/169719 |
| N153 | On hot days when the home battery is full and we are exporting, run the air conditioning harder, and back off as soon as the battery starts to discharge. | `threshold` `branch` `compare-two-values` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=5 |
| N154 | If the solar panels did not heat the water enough during the day, heat it on the night tariff. | `time` `threshold` `branch` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=5 |
| N155 | Warm the house up before the expensive hours start, and let it coast through them. | `math` `time` `other` | https://community.home-assistant.io/t/optimizing-hvac-energy-savings-with-nordpool-15-min-pricing-the-theory-part-1-of-3-understanding-the-concept/936741 |
| N156 | Tell me when the electricity price goes below zero, so I can run the washing machine. | `threshold` `notify` | https://community.home-assistant.io/t/any-good-ideas-are-welcome-nordpool-energy-price-per-hour/34646 |

## Water and leaks

| # | Need | Features | Source |
|---|---|---|---|
| N157 | Close the main water valve the moment any leak sensor gets wet, and tell me which one it was. | `any-or-all` `value-change` `variable` `notify` | https://selorahomes.com/recipes/safety/leak-auto-shutoff/ |
| N158 | Sound the siren and announce on all speakers when a flood sensor detects water. | `value-change` `parallel` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=5 |
| N159 | Close the main water valve when we leave home and open it when we come back, but leave it open until the dishwasher has finished. | `presence` `branch` `wait-until` | https://mkuthan.github.io/blog/2024/12/08/home-assistant-automations |
| N160 | Warn me if water has been flowing without a break for 30 minutes, for example a running toilet or a burst pipe. | `threshold` `duration` `notify` | https://community.home-assistant.io/t/water-monitor-smart-water-sessions-leak-detection/920519 |
| N161 | Warn me if any water is used while nobody is home. | `presence` `threshold` `notify` | https://community.home-assistant.io/t/help-with-water-sensor-and-statistics/13154 |
| N162 | Run the hot-water circulation pump for five minutes when someone walks into the bathroom, but not more than once an hour. | `value-change` `delay` `history` | https://community.home-assistant.io/t/secondary-return-pump-using-pirs/971315 |
| N163 | Turn the water pressure pump off at 23:00 and back on at 7:00. | `time` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=4 |
| N164 | Top up the pool for 15 minutes every night, and text me if the filling runs longer than 30 minutes. | `time` `duration` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=4 |
| N165 | Send a daily summary of how much water we used. | `schedule` `history` `notify` | https://docs.smarthomeshop.io/en/waterp1meterkit-v2/usage |
| N166 | Tell me if the sump pump has run more than ten times in the last hour. | `counter` `history` `threshold` `notify` | https://community.home-assistant.io/t/sump-pump-cycles/359238 |

## Media

| # | Need | Features | Source |
|---|---|---|---|
| N167 | Dim the living-room lights when a film starts, bring them up to half when it is paused, and to full when it stops. | `value-change` `branch` `scene` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=2 |
| N168 | After 20:30, when a film starts, ask on my phone whether to start cinema mode, and only dim the lights if I say yes. | `value-change` `time` `notify-action` `wait-timeout` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=3 |
| N169 | Pause the film when someone gets up from the sofa, and resume it once they have sat still again for ten seconds. | `value-change` `duration` `variable` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=3 |
| N170 | Pause whatever is playing when the doorbell rings. | `event` `group-target` | https://selorahomes.com/recipes/media/pause-media-on-doorbell/ |
| N171 | For a doorbell announcement, turn the speaker up, wait until the message has finished playing, and then restore the volume it had before. | `event` `variable` `wait-until` `scene` | https://community.home-assistant.io/t/wait-for-volume-level-set-automation/799715 |
| N172 | When the game console turns on, switch the TV input, set the volume and the gaming lights; when it turns off, put everything back. | `value-change` `scene` `branch` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543 |
| N173 | Turn the subwoofer on when the amplifier starts drawing power, and off when it stops. | `threshold` `value-change` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=2 |
| N174 | When the shower starts on a weekday morning, play the news in the bathroom; at other times play relaxing music. | `value-change` `schedule` `branch` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=5 |
| N175 | Turn the TV volume down at 22:00 to keep the house quiet at night. | `time` | https://www.home-assistant.io/actions/media_player.volume_down/ |
| N176 | Turn on the light strip behind the TV when it is dark and the TV is on. | `value-change` `sun` `any-or-all` | https://9to5google.com/2023/06/13/google-home-script-editor-automation/ |
| N177 | Wake up the media server when someone arrives home. | `presence` | https://community.smartthings.com/t/list-out-your-smartthings-automations/46950 |
| N178 | Put the bedroom TV on the news when I first move in the bedroom in the morning. | `value-change` `time` `variable` | https://community.smartthings.com/t/list-out-your-smartthings-automations/46950 |
| N179 | Lock the front and back doors when a film starts. | `value-change` `group-target` | https://control4.com/blog/78-home-automation-ideas |

## Appliances

| # | Need | Features | Source |
|---|---|---|---|
| N180 | Tell me when the washing machine is done: after it has been running, its power has stayed under 5 W for three minutes. | `threshold` `duration` `variable` `notify` | https://community.home-assistant.io/t/notify-or-do-something-when-an-appliance-like-a-dishwasher-or-washing-machine-finishes/254841 |
| N181 | Announce on the speakers when the dryer has finished, but only if someone is home. | `value-change` `presence` `branch` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=2 |
| N182 | Show the laundry status on a lamp: red while the washer runs, green when it is done, off once the clothes are moved to the dryer. | `threshold` `value-change` `scene` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=2 |
| N183 | If the dishwasher finished while my son was out, remind him to empty it when he gets home. | `value-change` `presence` `wait-until` `notify` | https://community.smartthings.com/t/list-out-your-smartthings-automations/46950 |
| N184 | Switch the espresso machine on when my phone alarm goes off. | `event` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=3 |
| N185 | Switch the kettle on at 7:00 on weekdays. | `schedule` | https://smarthomescene.com/blog/20-home-assistant-automations-for-beginners/ |
| N186 | Tell me if the fridge or freezer door has been open for more than a minute, and flash a light in the living room. | `value-change` `duration` `parallel` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=7 |
| N187 | Warn me if the freezer has been warmer than -15 °C for 15 minutes. | `threshold` `duration` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=2 |
| N188 | Turn the 3D printer off once it is idle and the nozzle has cooled below 50 °C. | `value-change` `threshold` `any-or-all` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=2 |
| N189 | Turn the printer on when a print job arrives, and off a few minutes after it is done. | `value-change` `delay` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=6 |
| N190 | Remind me when the dishwasher reports that the rinse aid is low. | `value-change` `notify` | https://selorahomes.com/recipes/kitchen/dishwasher-rinse-aid-low/ |
| N191 | When the washer or dryer reports a fault, tell me which machine it is and what the error says. | `value-change` `variable` `notify` | https://selorahomes.com/recipes/laundry/washer-dryer-fault-alert/ |
| N192 | Put the fridge into holiday mode when we go away, and restore its normal settings when we are back. | `mode` `scene` `state-persists` | https://selorahomes.com/recipes/kitchen/fridge-vacation-mode/ |
| N193 | Turn on the fridge's fast cooling a few hours before a party that is in the calendar, and off when the party ends. | `calendar` `math` | https://selorahomes.com/recipes/kitchen/fridge-ice-boost/ |
| N194 | Start the robot vacuum at 10:00 on weekdays, but if the car is still in the driveway, ask me first. | `schedule` `branch` `notify-action` `wait-timeout` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=7 |
| N195 | Press a button in a room to have the robot vacuum clean only that room. | `event` `variable` | https://lr.in.psf.lt/r/homeautomation/comments/18wzdfg/what_automation_are_you_most_proud_of_or_find_the/ |
| N196 | Work out from the power use whether the washing machine is washing, spinning or finished, and show the stage. | `threshold` `duration` `variable` `branch` | https://community.home-assistant.io/t/detect-and-monitor-the-state-of-an-appliance-based-on-its-power-consumption-v2-1-1-updated/421670 |
| N197 | Tell me when the oven has reached the temperature I set. | `compare-two-values` `notify` | https://control4.com/blog/78-home-automation-ideas |
| N198 | Switch the cross-trainer's plug on only when its vibration sensor feels someone using it, so it does not draw standby power the rest of the time. | `value-change` `duration` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=2 |

## Buttons and remotes

| # | Need | Features | Source |
|---|---|---|---|
| N199 | One press on the bedside button toggles my reading lamp; a long press turns off every light in the house. | `event` `branch` `group-target` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=6 |
| N200 | A double press on the kitchen switch opens the garage door. | `event` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=4 |
| N201 | Holding the up or down button on the remote keeps changing the brightness until I let go. | `event` `repeat` `wait-until` | https://community.home-assistant.io/t/zha-deconz-zigbee2mqtt-ikea-5-button-remote-universal-blueprint-all-actions-double-click-events-control-lights-media-players-and-more-with-hooks/277211 |
| N202 | Turning the cube dims the light by how far I turn it, and flipping it moves to the next scene. | `event` `math` `branch` | https://community.home-assistant.io/t/zigbee2mqtt-xiaomi-cube-controller/393203 |
| N203 | Each press on the kids' room switch moves to the next step: cozy, then full, then off. | `event` `variable` `counter` `scene` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=6 |
| N204 | A long press in the kids' room gives cozy light for ten minutes and then switches it off. | `event` `delay` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=6 |
| N205 | The hot-tub button turns on the string lights and the spa pump, sets the water to 38 °C, and turns the button's own light blue. | `event` `parallel` `scene` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=4 |
| N206 | A "cleaning" button turns every light on full and stops the heating and ventilation until I press it again. | `event` `variable` `scene` `state-persists` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543 |
| N207 | A four-button remote recalls the room's scenes: bright, relaxed, dinner and all off. | `event` `scene` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=7 |
| N208 | A button by the front door turns off every light in the house except those in the bedroom. | `event` `group-target` `other` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=7 |
| N209 | A "good night" wall button turns off the TV, locks the doors, arms the alarm in home mode, sets the heating to 15 °C and turns off the downstairs lights. | `event` `group-target` `mode` `parallel` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543 |
| N210 | Holding my phone to an NFC tag on the bins records that they have been put out, so no more bin reminders are sent. | `event` `variable` `history` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=3 |
| N211 | Make the old wall switch control the smart bulbs in the room instead of cutting their power. | `event` `group-target` | https://community.openhab.org/t/switch-and-dimmers-rule-5-x/146842 |
| N212 | A button switches the TV sound between the soundbar and the headphones. | `event` `branch` `variable` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=6 |

## Time, sun and schedules

| # | Need | Features | Source |
|---|---|---|---|
| N213 | When I switch off my phone alarm, mark us as awake, turn the bedroom lamps on if it is still dark, and open the kitchen blinds if it is bright enough. | `event` `variable` `sun` `threshold` `branch` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=7 |
| N214 | Switch Night mode on at 22:30 and off at 6:30. | `time` `mode` | https://mkuthan.github.io/blog/2024/12/08/home-assistant-automations |
| N215 | Turn the front lights on when the sun is 4° below the horizon instead of at a fixed sunset time. | `sun` `threshold` | https://mkuthan.github.io/blog/2024/12/08/home-assistant-automations |
| N216 | From Sunday to Thursday at 22:30, pause the music, dim the lights and announce bedtime, but leave Friday and Saturday alone. | `schedule` `group-target` `notify` | https://community.homey.app/t/fun-flow-showcase/66628 |
| N217 | If my calendar says "home office" today, heat the office from 8:00. | `calendar` `time` `branch` | https://community.home-assistant.io/t/calendar-notifications-actions/612326 |
| N218 | Turn the heated towel rail on at 6:30 every morning for one hour. | `time` `delay` | https://control4.com/blog/78-home-automation-ideas |
| N219 | When I say good night, switch the candles and lamps off one room after another, a few seconds apart. | `event` `delay` `repeat` `group-target` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=3 |
| N220 | Heat the water an hour before my partner's late shift ends, using the shift times from their work calendar. | `calendar` `math` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=5 |
| N221 | Switch the hallway to its day scene at sunrise and to its evening scene at sunset. | `sun` `scene` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=6 |
| N222 | Run the pool pump from 10:00 to 16:00, but only in the summer months. | `time` `schedule` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=6 |
| N223 | Between the holiday start and end dates I enter, use the holiday lighting and keep the heating low. | `variable` `calendar` `mode` | https://community.home-assistant.io/t/holiday-away-lighting/871550 |

## Garden and outdoors

| # | Need | Features | Source |
|---|---|---|---|
| N224 | Water the vegetable garden at 6:00 only if the soil is dry and less than 5 mm of rain fell in the last days or is forecast. | `time` `threshold` `weather` `history` `math` | https://lazyadmin.nl/smart-home/home-assistant-garden-irrigation-automation/ |
| N225 | Skip the sprinklers on days when enough rain is forecast, and switch them back on when it is dry. | `weather` `threshold` `variable` | https://selorahomes.com/recipes/outdoors/irrigation-rain-skip/ |
| N226 | Water the garden longer on hot days. | `weather` `threshold` `math` | https://community.home-assistant.io/t/gardena-6-way-mechanical-irrigation-controller/1010174 |
| N227 | Water the garden zones one after another, ten minutes each. | `repeat` `delay` `group-target` | https://community.home-assistant.io/t/gardena-6-way-mechanical-irrigation-controller/1010174 |
| N228 | Warn me in the evening if frost is forecast for the night, so I can cover the plants. | `weather` `threshold` `time` `notify` | https://dev.to/disane/frost-warning-with-home-assistant-2bf4 |
| N229 | Switch the greenhouse heater on below 3 °C, and alert me if it is on but the temperature keeps falling. | `threshold` `history` `branch` `notify` | https://community.home-assistant.io/t/securing-temperature-control-in-greenhouse/722170 |
| N230 | Tell me if the robot mower has not gone back to its base within two hours of starting. | `value-change` `wait-timeout` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543 |
| N231 | Turn the garden lights on when the patio door or the gate opens after dark, and keep them on until it is closed again. | `value-change` `sun` `any-or-all` `wait-until` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543 |
| N232 | After 22:00, keep the outdoor lights off, but turn them on with motion or a door opening, and off after ten quiet minutes. | `time` `value-change` `any-or-all` `duration` `restart-mode` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=7 |
| N233 | Light the backyard in a colour at sunset, and switch it to bright white for five minutes whenever the yard door opens. | `sun` `value-change` `scene` `delay` `restart-mode` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=7 |
| N234 | Text me when the hot tub has reached 32 °C, and have the speaker announce it. | `threshold` `parallel` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=4 |
| N235 | Start heating the hot tub at the right moment so it is at 38 °C by 19:00, based on how fast it usually heats up. | `time` `math` `history` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=5 |
| N236 | Turn the outdoor speakers off ten minutes after the spa pump stops. | `value-change` `duration` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=5 |
| N237 | Run the gutter heating cable between 10:00 and 16:00, only when it is below freezing and it stopped snowing less than a day ago. | `time` `threshold` `weather` `history` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=7 |
| N238 | Tell me when the soil of a pot plant is too dry. | `threshold` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=2 |
| N239 | When the doorbell rings in the evening, turn the porch light on at 75 %. | `event` `sun` | https://support.google.com/googlehome/answer/7029585?hl=en |
| N240 | When there is motion on the driveway at night, turn on the floodlights and start recording, and turn the lights off after five minutes. | `value-change` `sun` `parallel` `delay` | https://community.smartthings.com/t/list-out-your-smartthings-automations/46950 |

## Pets and children

| # | Need | Features | Source |
|---|---|---|---|
| N241 | Feed the fish at 9:10: stop the filter, run the feeder, restart the filter after ten minutes, and count down the days of food left. | `time` `delay` `counter` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543 |
| N242 | When the food countdown reaches zero, tell me and stop the automatic feeding. | `counter` `threshold` `variable` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543 |
| N243 | Tell me at 14:00 if the fish have not been fed today. | `time` `history` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543 |
| N244 | Keep the aquarium at 25 °C with the heater, and warn me if it gets too warm, too cold, or the reading has not changed for hours. | `threshold` `branch` `history` `notify` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543 |
| N245 | Turn the lizard's basking lamp on at sunrise and its night light on at sunset. | `sun` | https://home.google.com/get-inspired/google-home-for-pets/ |
| N246 | When we all leave, switch on the dog's heated pad and set the thermostat to eco rather than off. | `presence` `any-or-all` | https://home.google.com/get-inspired/google-home-for-pets/ |
| N247 | Alert me if the bird cage door opens while nobody is home. | `value-change` `presence` `notify` | https://home.google.com/get-inspired/google-home-for-pets/ |
| N248 | Turn the lights red if the cat has not come home for 12 hours. | `presence` `duration` `scene` | https://tractive.com/blog/en/press/lg-and-tractive-partner-to-bring-pet-safety-to-the-homey-smart-home-platform |
| N249 | Announce on the speakers when the dog leaves the garden. | `presence` `notify` | https://tractive.com/blog/en/press/lg-and-tractive-partner-to-bring-pet-safety-to-the-homey-smart-home-platform |
| N250 | Play calming music for the dog when the alarm is set to Away. | `value-change` `mode` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=6 |
| N251 | A "dog out" button disarms the garden sensors and lights the garden while I let the dog out at night, and re-arms after ten minutes. | `event` `mode` `delay` `scene` | https://control4.com/blog/78-home-automation-ideas |
| N252 | Turn on the TV with pet videos when the camera sees the dog in the living room while we are out. | `value-change` `presence` | https://home.google.com/get-inspired/google-home-for-pets/ |
| N253 | Text me if a child goes into our bedroom while the kids are home alone. | `presence` `value-change` `branch` `notify` | https://community.smartthings.com/t/list-out-your-smartthings-automations/46950 |
| N254 | Check that the kids brushed their teeth morning and evening, and remind them if they missed a session. | `time` `history` `branch` `notify` | https://selorahomes.com/recipes/bathroom/kids-brushing-check/ |
| N255 | On school days, wake the kids at 7:00 with a voice alarm and their room light, but not in the school holidays. | `schedule` `calendar` | https://www.makeuseof.com/ways-to-make-smart-home-child-friendly/ |
| N256 | Turn off the game console and TV in the kids' room at 20:30 on school nights. | `schedule` `group-target` | https://www.makeuseof.com/ways-to-make-smart-home-child-friendly/ |
| N257 | A homework button lights the desk, dims the ceiling light and mutes notifications for an hour, then puts everything back. | `event` `scene` `delay` | https://blog.smartthings.com/roundups/make-school-nights-easier-with-a-kid-friendly-smart-home/ |
| N258 | Count down a child's screen time while games are running, pause the count during learning apps, and log them out at zero. | `value-change` `counter` `math` `branch` `state-persists` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=7 |
| N259 | Keep the kids' TV below a set maximum volume. | `value-change` `threshold` | https://control4.com/blog/78-home-automation-ideas |
| N260 | Alert my watch if the cupboard with the cleaning products has been open for more than two minutes. | `value-change` `duration` `notify` | https://community.smartthings.com/t/list-out-your-smartthings-automations/46950 |
| N261 | Read out each child's chores for the day when asked. | `event` `variable` `notify` | https://community.home-assistant.io/t/share-your-favourite-or-most-useful-automations/20909 |
| N262 | Alert me if a window or a side door opens after the kids' bedtime. | `value-change` `time` `any-or-all` `notify` | https://blog.smartthings.com/roundups/make-school-nights-easier-with-a-kid-friendly-smart-home/ |
| N263 | Dim the landing light when my daughter closes her bedroom door at bedtime, but keep it on if she opens the door in the night. | `value-change` `time` `branch` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=7 |
| N264 | Warn the kids that it is bedtime, then turn off their TVs ten minutes later. | `time` `notify` `delay` | https://control4.com/blog/78-home-automation-ideas |

## Health and care

| # | Need | Features | Source |
|---|---|---|---|
| N265 | Medication reminder at 8:00 with "Taken", "Later" and "Skip" buttons; "Later" asks again after 15 minutes, and it keeps asking until someone answers. | `time` `notify-action` `wait-timeout` `repeat` `variable` | https://community.home-assistant.io/t/advanced-medication-reminder/300137 |
| N266 | If grandma is home and none of her sensors has seen movement for several hours during the day, alert the family, but never at night. | `presence` `any-or-all` `duration` `time` `notify` | https://community.smartthings.com/t/no-motion-for-a-period-of-time-elderly-care/15667 |
| N267 | If there has been no movement in her bedroom, hallway or kitchen by 10:00, send a gentle check-in message, except on days she is away. | `time` `history` `any-or-all` `variable` `notify` | https://www.linknlink.com/blogs/guides/elder-care-automation-home-assistant-mmwave-presence-sensors |
| N268 | If someone has been in the bathroom much longer than usual, quietly ask a caregiver to check. | `value-change` `duration` `notify` | https://www.linknlink.com/blogs/guides/elder-care-automation-home-assistant-mmwave-presence-sensors |
| N269 | A help button that alerts the family and a neighbour at the same time. | `event` `parallel` `notify` | https://community.home-assistant.io/t/how-to-assist-your-older-parents-remotely/603519 |
| N270 | Each day at a set time, ask the next family member in turn to call grandma. | `schedule` `counter` `notify` | https://community.home-assistant.io/t/how-to-assist-your-older-parents-remotely/603519 |
| N271 | Turn on the air conditioner when grandma's room gets above 27 °C or very humid. | `threshold` `any-or-all` | https://community.home-assistant.io/t/how-to-assist-your-older-parents-remotely/603519 |
| N272 | Send grandma a friendly spoken message at random moments. | `random` `notify` | https://community.home-assistant.io/t/how-to-assist-your-older-parents-remotely/603519 |
| N273 | When grandma taps "I'm fine" or confirms her morning routine, skip the check-in reminders for the rest of the day. | `event` `variable` `branch` | https://www.linknlink.com/blogs/guides/elder-care-automation-home-assistant-mmwave-presence-sensors |

## Maintenance

| # | Need | Features | Source |
|---|---|---|---|
| N274 | Every day at 18:00, send one message listing all devices whose battery is below 20 %. | `time` `threshold` `any-or-all` `variable` `notify` | https://community.home-assistant.io/t/low-battery-level-detection-notification-for-all-battery-sensors/258664 |
| N275 | Tell me if any Zigbee device has not reported for 24 hours, with its name and when it was last heard from. | `schedule` `history` `any-or-all` `variable` `notify` | https://community.home-assistant.io/t/offline-detection-for-z2m-devices-with-last-seen/310138 |
| N276 | When the internet has been down for five minutes, power-cycle the modem; if it is still down, try again after 15, 30 and 60 minutes, and log the outage. | `duration` `repeat` `wait-until` `counter` `math` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=5 |
| N277 | Tell me when an update is available for the hub, and when I tap "Update", make a backup first and then install it. | `value-change` `notify-action` | https://community.home-assistant.io/t/update-notifications-core-os-addons-hacs-etc/409161 |
| N278 | Remind me to change the furnace filter after 500 hours of fan run time, and let me reset the count when I have changed it. | `history` `counter` `threshold` `state-persists` `notify` | https://community.home-assistant.io/t/hvac-fan-runtime-filter-replacement-date-and-reset-button/313890 |
| N279 | When the Wi-Fi access point stops responding, switch its smart plug off and back on after one minute. | `value-change` `duration` `delay` | https://community.home-assistant.io/t/what-is-your-most-useful-automation/648543?page=5 |
| N280 | Remind me to test the smoke alarms if the "tested" button has not been pressed for six months. | `history` `threshold` `notify` | https://community.home-assistant.io/t/input-button-time-since-pressed/633441 |
| N281 | Tell me when the system's health score drops sharply. | `threshold` `history` `notify` | https://selorahomes.com/recipes/maintenance/selora-ai-health-alert/ |
| N282 | When the UPS battery falls below 20 %, shut the home server down cleanly. | `threshold` | https://mkuthan.github.io/blog/2024/12/08/home-assistant-automations |
| N283 | Ignore changes from a flaky door sensor that last less than two seconds. | `duration` `other` | https://community.openhab.org/t/debounce-5-2-0-0-5-9-9-9/169708 |
| N284 | Remind me every few weeks to clean the robot vacuum's brushes and filter. | `schedule` `notify` | https://control4.com/blog/78-home-automation-ideas |

## Feature counts

The table covers all 284 needs above, and each tag counts once per row. Tags marked with * are the four extra tags. Share is the percentage of the 284 needs that use the tag.

| Tag | Count | Share |
|---|---|---|
| value-change | 93 | 33 % |
| notify | 85 | 30 % |
| threshold | 59 | 21 % |
| time | 57 | 20 % |
| branch | 51 | 18 % |
| variable | 43 | 15 % |
| duration | 40 | 14 % |
| presence | 40 | 14 % |
| event | 38 | 13 % |
| any-or-all | 37 | 13 % |
| group-target | 27 | 10 % |
| sun | 24 | 8 % |
| scene | 23 | 8 % |
| schedule | 22 | 8 % |
| delay * | 20 | 7 % |
| history | 20 | 7 % |
| math | 20 | 7 % |
| mode * | 17 | 6 % |
| other | 14 | 5 % |
| parallel | 12 | 4 % |
| weather | 12 | 4 % |
| calendar | 10 | 4 % |
| wait-until | 10 | 4 % |
| counter | 9 | 3 % |
| notify-action | 9 | 3 % |
| repeat | 9 | 3 % |
| compare-two-values | 7 | 2 % |
| state-persists | 6 | 2 % |
| wait-timeout | 5 | 2 % |
| fade * | 4 | 1 % |
| restart-mode | 4 | 1 % |
| delay-cancel | 3 | 1 % |
| random * | 2 | 1 % |
| queued-mode | 0 | 0 % |

How far each kind of rule model gets:

- 98 needs (35 %) use only a device change, a number threshold, "for N minutes", a clock time, the sun, days of the week, presence, a button or doorbell event, "any of / all of" a set of devices, a group of devices as the target, a notification and a scene.
- Adding if/else raises this to 125 needs (44 %).
- Also allowing house modes and simple flags, a delay inside the rule, parallel actions, weather, the calendar and notification buttons raises it to 197 needs (69 %).
- The other 87 needs (31 %) need at least one of these: looking back in time, arithmetic, counters, comparing two sensors, waiting for something to happen (with or without a time limit), repeating, fading, restart or cancel behaviour, state that survives a restart, or randomness.

What stands out:

- Almost every household needs the same backbone. Most rules start from a device changing state, end with a notification, check a number against a limit or a clock time, and often need a simple if/else.
- "For N minutes" and "any of / all of" each appear in about one need in seven, and they often appear together, as in "when any window has been open for ten minutes". The editor should treat both as basic building blocks.
- Rules need memory more often than expected. Most `variable` uses are about saying which device it was ("the kitchen window is open"), remembering a previous setting to restore it later, or doing something only once a day. Home, Away, Night, Holiday, Guest and Party modes come up again and again (`mode`, 17), so they should be built into the system rather than rebuilt in every home.
- "Put it back the way it was" is common: heating after a window closes, speaker volume after a doorbell announcement, lights after the kitchen-timer flash, and the room after a homework hour. Saving and restoring a state must be easy.
- Power-user features are rare but valuable. History, arithmetic, counters, comparing two sensors, persistent state and randomness are each used by 7 % or fewer. They cluster in energy prices, irrigation, elder care and maintenance reminders, which are high-value needs, so they should be possible without being in everyone's way.
- Queued mode never came up. Restart mode was tagged only four times, but it is hidden in every motion light ("on with motion, off N minutes after the last motion"). The editor should offer that pattern as one block, so households never meet the concept.
- On/off pairs with a gap appear often, such as "fan on above 26 °C, off below 24 °C" and "dehumidifier above 60 %, humidifier below 40 %". A one-trigger-one-action model needs two rules for each, so a "keep between" building block would help.
- The hardest needs for a simple when-if-then model keep running over time. In 42 needs (15 %), the rule must pause, wait for something, ask and wait for an answer, repeat until a door is opened, or fade over minutes. Examples are N096 (lock as soon as the open door closes), N124 (repeat until the washer door opens), N139 (escalate if nobody answers) and N265 (medication reminder). A second hard group is "it has not happened since…" (N122, N243, N254, N267). That is a check that something is absent, not a reaction to an event, and it needs history or a timer.

Limits of this list: the tags were assigned by one reader, so the counts are a guide, not exact figures. Many sources come from Home Assistant users, who are more technical than typical HomeSM households. The power-user features are probably over-represented, and the simplest needs (one light, one time) are under-represented because people rarely write about them.
