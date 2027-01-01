# Use gwt from your phone

[日本語](phone-connection.ja.md)

Your phone connects directly to gwt on your computer, also from outside your
home. You run no server. You set a phone up once for each computer;
after that you only open gwt on the phone.

This is still being tested: it has not been verified on physical phones yet.

## What you can do

| Screen on the phone | What it is for |
| --- | --- |
| **PM** | Talk with the project's Project Manager. |
| **Needs you** | Answer the questions that wait for you. |
| **Tasks** | See the tasks. |
| **Terminal** | Read the agents' terminals and type into them. |

From v9.188.0, **Tasks** is the computer's own screen: you also add, start and stop
tasks there and write to their agents, with photos and files. A fifth tab, **More**,
opens the specs, the branches with their files, the agent history and the project's
settings. With an earlier gwt on the computer, the phone shows the four tabs above.

In **PM**, a sign beside each message that you sent says what became of it, as on the
computer:

| Sign | What it says |
| --- | --- |
| a clock | It is on its way. |
| a check | It is in the PM's terminal. The PM reads it when it is done with what it is on. |
| **Read** | The PM read it. |
| **Not sent**, with the reason | Tap **Send again**. The PM gets it once, however often you do. |

Three dots at the end of the talk mean that the PM is at work.

**Tasks at once** on the **Tasks** screen opens the number of tasks that this computer
runs at the same time, for all its projects. You change it there, or ask the PM and
allow its question under **Needs you**.

From v9.188.0 you answer every question under **Needs you** on the phone too, also
those that let gwt act: an update, a changed setting, a rule. The question says what would
happen, and **Details** has the exact request. What nobody can take back, such as deleting
or publishing something, is asked once more before it is sent. Whoever can open the phone
can answer, so end the access of a phone that you lost.

To update gwt from outside, ask the PM for it and allow its questions: one for the
download, and one to install it once the agents are done.

Some things stay on the computer: allowing a phone, sign-ins, and the rest of gwt's own
settings.

## What you need

- gwt v9.187.0 or later, running on the computer. The computer must not sleep.
- A GitHub account, with `gh auth login` done on the computer. If you have several
  computers, use the same account on each.
- A phone with a camera. You do not sign in to GitHub on it.

## Connect the first computer

On the computer:

1. Open a project. The phone starts with it, and a code cannot be shown on Home.
2. Open **gwt settings** in the list on the left, then **Phone & system**. **Phone
   connection** is on that page.
3. Press **Turn on**.
4. Press **Show QR code**.
5. Only the first time, gwt asks to create a private repository. Press **Create and
   continue**.
6. When **Allow this phone at GitHub** appears, follow its two steps: install the gwt
   app for the repository `gwt-mobile-link` only, then open GitHub and enter the code
   shown. The app is installed only once.

The QR code is now on the screen. It works once and for five minutes; **New code**
shows another one.

On the phone:

1. Open the address shown under the QR code.
2. On an iPhone or iPad, add the page to the Home Screen: tap **Share**, then **Add to
   Home Screen**. Go on from the new icon, not from Safari. The two remember
   computers separately.
3. Tap **Scan with the camera** and point it at the QR code. The phone shows a
   six-digit number.

Back on the computer:

1. If gwt shows the same number, press **Allow**.
2. gwt opens one more window. Press **Allow this phone** in it. If you do not see the
   window, look on your other screens or in the taskbar.

The phone now shows the project. On Windows, the firewall may ask about gwt the first
time a phone connects. Allow it; otherwise the phone may not get through.

**The connection stays on until you turn it off.** After an update, after you quit gwt or
after the computer restarts, it turns on again by itself as soon as gwt is open, with
the same phones and the same fixed port. While gwt updates, the phone says so and connects again by itself. While gwt is closed, no phone connects. A phone
you lose can therefore connect until you end its access, see **Stop using it**.

## Go to another project

From v10.0.0 on the computer, one permission covers every project that is open there,
also one you add later. Tap the name at the top of the phone's screen and choose the
project. The number beside it is how many questions wait in the other projects.

A phone that you allowed with an earlier gwt stays at its one project until you say so:
on the computer, under **Phone connection**, press **Allow all projects** beside the
phone, and again in the window that gwt opens. You need no new code.

With an earlier gwt on the computer, add each project with a code of its own, as below.

## Add another computer

1. On the other computer, follow the steps above until the QR
   code shows.
2. On the phone, tap **‹ Computers** at the top left to open the list **Your computers**, then tap
   **Add a computer**.
3. Scan the code and allow the phone as before.

Add them one by one: finish one before you start the next. When the phone knows more
than one, gwt opens with the list **Your computers**. Tap a line to switch. The
questions of all of them are under **Needs you** below the list. **Not checked** beside a
computer means that nobody looked there, mostly because its gwt is too old; open it to see.

A browser on another computer can open the same page. There you press **Copy code**
under the QR code and paste it instead. Only add a computer to a browser that nobody
else uses.

## When it does not connect

| The phone shows | What to do |
| --- | --- |
| **… did not answer** / **Did not answer** | The computer is asleep or off, gwt is not running, or **Phone connection** is off. If it could not turn on again after a restart of gwt, that page says why. Also check that both set their date and time automatically. |
| **These networks do not allow a direct connection** / **No direct connection** | The computer answered, but the network between the two blocks them. Switch between Wi-Fi and mobile data, use the computer's own Wi-Fi, or turn off a VPN. |
| **GitHub cannot be reached** | Open github.com on the phone, then try again in a few minutes. |
| **This code has expired** | Press **New code** on the computer and scan it. |
| **Not allowed on your computer** | Somebody pressed **Decline**, or the five minutes were over. Show a new code. |
| **GitHub no longer lets this phone reach …** / **Needs a new code** | Try again. If it stays, show a new code on that computer. |
| **This phone's access has ended** | It was ended on the computer, or 90 days have passed. Scan a new code. |
| **gwt could not trust the answer** / **Could not be trusted** | Update gwt on the computer, then scan a new code. |

The computer says more under **Phone connection**: a problem with GitHub, and the last
connection that did not work.

**Open a project first** on the computer means that you opened **gwt settings** from
Home. Open the project, then **gwt settings** again.

### Company, school and hotel networks

These networks, and VPNs, often block direct connections. gwt never sends your screen
through another place, so it cannot connect there. Try mobile data on the phone first.
If only the computer's network is in the way, **Use a fixed port** under **Phone
connection** can help, but you must let that port through the router yourself. On a
network that is not yours, ask whoever runs it before you use gwt from outside or
change a router.

## Stop using it

- **One phone:** under **Allowed phones** on the computer, press **End access**. The
  phone is cut off at once. Each line there stands for one time you allowed a phone: one
  that scanned a new code has several lines with the
  same name. Each line says when you added it and when it was last connected, and the
  one in use says **Connected now**. To stop the phone, end all of them, on every
  computer it was added to.
- **All phones for now:** press **Turn off** beside **Connect from your phone**. It then
  stays off, also after gwt restarts.
- **A lost phone:** press **End access** for it on every computer, then **Remove all
  keys** on one of them. Every phone then needs a new code on each computer.
  When **Remove all keys** is not there, gwt takes the keys back by itself.
- **A computer you no longer want in the list:** tap the pencil beside it under **Your
  computers** on the phone, then **Remove from this phone**. This alone does not end the
  phone's access; press **End access** on the computer too.

If you delete the Home Screen icon, expect to scan a new code for each computer.

## Where your keys are, and what GitHub sees

- **On the phone:** a key made in the browser. It cannot be read out, also not by the
  page itself. The phone also keeps a GitHub key that reaches only the repository
  `gwt-mobile-link`.
- **On the computer:** the computer's own key, the list of allowed phones and their
  GitHub keys are in `~/.gwt/mobile/host`. Only your user account can open them. Do not
  copy this folder to anyone.
- **On GitHub:** the private repository `gwt-mobile-link` in your account. The phone and
  the computer leave signed requests to connect there, which contain their network
  addresses. No code, conversation or terminal text goes there.
- **Between the two:** everything else, encrypted, without a stop in between. To learn
  their own addresses, both ask public STUN servers of Cloudflare and Google, which
  see the address and nothing else.

Somebody who can read that repository still cannot open gwt. Whoever has your unlocked
phone can, until you press **End access**.
