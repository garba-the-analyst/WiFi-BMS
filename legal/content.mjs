// The one source of truth for the Terms of Use and the Privacy Policy.
//
// `node build.mjs` turns this file into:
//   - web/public/terms.html and web/public/privacy.html  (static pages: they load before login, need no JavaScript)
//   - legal/out/Terms-and-Privacy.docx                     (the Word document)
// so the document and the platform can never disagree. Edit THIS file, then rebuild. See docs/legal.md.
//
// Text in {{double braces}} is filled from `operator` below. A field left empty shows as a highlighted
// [placeholder] in the Word document and as plain [placeholder] on the web, and `build.mjs` lists what is missing.
//
// This is a carefully drafted starting text for a Nigerian Wi-Fi operator (NDPA 2023, FCCPC Act 2018, Cybercrimes
// Act 2015). It is not legal advice: have a Nigerian lawyer review it before it is relied on.

export const operator = {
  brand: 'Waste2Light Wi-Fi',
  site: 'wifi.waste2light.com',
  // ---- fill these in (they are the facts only the business knows) ----
  legalName: 'Waste2light Ltd', // e.g. the registered company or business name
  registration: 'RC 7249433', // CAC registration number (RC / BN)
  address: 'No 39 Mypa Junction, Bosso, Minna, Niger State', // registered or main business address, Minna, Niger State
  email: 'admin@waste2light.com', // an address that is read: it receives privacy requests and complaints
  phone: '08134392943', // support line (also shown on the portal as supportPhone)
  ndpcStatus: '', // e.g. "registered with the NDPC as a data controller of major importance (ref ...)" or "not required to register"
  dpo: '', // name or title of the person responsible for data protection (may be the owner)
};

export const meta = {
  version: '2026-12', // keep equal to TERMS_VERSION in api/src/radius.rs
  effective: '17 December 2026',
};

// Block kinds: { p }, { ul: [...] }, { ol: [...] }, { table: { head: [...], rows: [[...]] } }, { note }
export const documents = {
  terms: {
    title: 'Terms of Use',
    lead: [
      'These terms are the agreement between you and {{legalName}} (“we”, “us”) for using the {{brand}} internet service at {{site}} and on our Wi-Fi networks. Please read them. By tapping “I accept”, connecting to the network, or paying for a plan, you agree to them.',
      'We have written them in plain language. If something is unclear, ask us before you buy.',
    ],
    sections: [
      {
        h: 'Who can use the service',
        blocks: [
          { p: 'You must be 18 or over, or use the service with the knowledge and permission of a parent or guardian, who is then responsible for what you do on it.' },
          { p: 'You must give a phone number that is yours (or that you are allowed to use). We use it to send your access code and to reach you about a payment or a problem.' },
        ],
      },
      {
        h: 'What we provide',
        blocks: [
          { p: 'We provide internet access over Wi-Fi from our satellite and radio links, as a shared service. We work to keep it fast and available, but we cannot promise it will be uninterrupted, error-free or any particular speed.' },
          { ul: [
            'Speeds depend on your plan, how many people are online, the weather, your device and your distance from the access point. The speed shown on a plan is the most your device can get, not a guarantee.',
            'We may pause the service for maintenance, repairs, power cuts or reasons outside our control (for example satellite or supplier outages). Where we can, we will give notice. A short interruption does not by itself entitle you to a refund; a long one that we caused may, see “Refunds”.',
            'Coverage is limited to the places our access points reach.',
          ] },
        ],
      },
      {
        h: 'Plans, vouchers and how your time or data is counted',
        blocks: [
          { p: 'Each plan shows its price, what you get, how long it lasts, how many devices it covers and its speed before you pay. That description is part of your agreement with us.' },
          { table: {
            head: ['Plan type', 'How it is counted', 'When it ends'],
            rows: [
              ['Hourly or other short time plan', 'Only the time your device is actually using the connection. A minute counts only if your device really sent or received data in that minute. Time when you are connected but idle is not counted.', 'When the time you bought is used up, or the plan’s validity period ends (shown on the plan, usually 24 hours from first use), or your device has been away from the network for longer than the plan’s “away limit” (shown on the plan, normally 1 hour). Time left on a plan that ended this way is not refundable.'],
              ['Daily, weekly or monthly plan', 'By the calendar, from your first connection: 1 day, 7 days or 30 days.', 'At the end of that period. Being away from the network does not end it.'],
              ['Data plan', 'By the data you use, up and down together.', 'When the data is used up, or the validity period ends.'],
            ],
          } },
          { ul: [
            'A plan starts when you first connect (unless it says otherwise). An unused voucher or code expires after the period shown on it.',
            'A plan covers the number of devices it states. Changing which device is covered may be limited, for example once a day.',
            'Some plans slow down after a daily amount of use (a “fair-use” limit). The plan says so if it does.',
            'Your access code or account is for you and your own devices. You may not sell or give away your plan to others unless the plan allows it.',
            'Our meters decide how much time or data you have used. If you think they are wrong, tell us and we will check; we will correct any mistake in your favour.',
          ] },
        ],
      },
      {
        h: 'Prices and payment',
        blocks: [
          { p: 'Prices are in Naira (₦) and include any taxes unless we say otherwise. You can pay by bank transfer, by card, from your wallet balance, or with a voucher we or an agent sold you.' },
          { ul: [
            'Payments are processed by licensed Nigerian payment providers that we choose and may change from time to time. Your card or bank-login details go to the provider and never reach our servers.',
            'If you pay by bank transfer, we show you a bank account made for that payment. Send exactly the amount shown, from your own account, before the time shown. A payment of a different amount, to the wrong account or after the time may not be matched automatically; contact us with your payment reference and we will sort it out.',
            'Your plan is activated once the payment provider confirms the payment. This is usually within a minute or two; it can take longer if the bank or provider is slow.',
            'A wallet balance is prepaid credit for buying plans. It earns no interest and cannot be withdrawn as cash except where a refund is due.',
          ] },
        ],
      },
      {
        h: 'Refunds',
        blocks: [
          { p: 'If something goes wrong, request a refund from your order page, or contact us, within 14 days. We review every request and reply promptly.' },
          { ul: [
            'We will refund you if you were charged but did not receive the plan, were charged twice, paid an amount for a plan that was not delivered, or the service we provided was substantially unusable because of a fault on our side.',
            'We do not refund time or data you have already used, or a plan that ended because you broke these terms or because of the away limit above.',
            'Refunds go back to your wallet, or to the account or card you paid with, as we agree with you. Your rights under Nigerian consumer-protection law are not affected by this section.',
          ] },
        ],
      },
      {
        h: 'Using the service properly',
        blocks: [
          { p: 'You agree not to use the service, or let anyone else use your plan, to:' },
          { ul: [
            'break any law in Nigeria, including laws on cybercrime, fraud, terrorism, child sexual abuse material, hate speech and copyright;',
            'send spam, scams or phishing, or harass, threaten or impersonate anyone;',
            'attack, scan, probe or disrupt networks, devices or services, or spread malware;',
            'share your connection with other devices through a phone hotspot, router or similar, or resell or redistribute the service, unless your plan clearly allows it;',
            'get around our limits or controls, for example by changing or faking your device address, sharing one code across more devices than it covers, or opening more connections than a normal user would;',
            'use so much of the shared capacity (for example sustained heavy downloading or hosting a public server) that other customers are affected.',
          ] },
        ],
      },
      {
        h: 'How we keep the network safe',
        blocks: [
          { p: 'To run the service, bill correctly and keep everyone safe, we record information about your device and your connection (see the Privacy Policy). We do not read or store the content of your communications, such as the pages you read, messages you send or files you open.' },
          { p: 'We use automated checks, for example to spot a connection being shared through a hotspot. If a check ends your session, you can contact us and a person will review it.' },
          { p: 'If you break these terms, we may warn you, slow or end your session, block your device, suspend or close your account, and cancel a plan without a refund. For a serious or repeated breach we may do this at once. We may also pass information to the police or another authority where the law requires it or where it is needed to deal with a crime.' },
        ],
      },
      {
        h: 'Your account',
        blocks: [
          { p: 'If you create a member account, keep your password and sign-in codes private. You are responsible for what is done through your account. Tell us at once if you think someone else is using it. We may ask you to confirm who you are before we change an account or give out information about it.' },
        ],
      },
      {
        h: 'Public Wi-Fi: protect yourself',
        blocks: [
          { p: 'A shared Wi-Fi network is not a private network. Other people nearby use it too. Use secure (HTTPS) sites and apps, keep your device updated, and do not share passwords or card details over an unprotected site. We are not responsible for loss that happens because of what you do online, or because of your device, software or other people using the same network.' },
        ],
      },
      {
        h: 'Our responsibility to you',
        blocks: [
          { p: 'The service is provided “as is” and “as available”. Subject to the next paragraph, we are not liable for loss of data, profit, business or opportunity, or for indirect or knock-on loss, arising from your use of, or inability to use, the service. Our total liability to you for any claim is limited to the amount you paid us for the plan the claim is about.' },
          { p: 'Nothing in these terms limits liability that cannot lawfully be limited, including liability for death or personal injury caused by our negligence, for fraud, or your rights as a consumer under Nigerian law.' },
        ],
      },
      {
        h: 'Changes to these terms or to the service',
        blocks: [
          { p: 'We may update these terms, for example when the law or our service changes. The version number and date at the top show which one applies. We will ask you to accept a new version where the change matters to you, and a change does not reduce what you have already paid for. If you do not agree with a change, stop using the service and ask for a refund of any unused plan. We may also change prices and plans; a change does not affect a plan you have already bought.' },
        ],
      },
      {
        h: 'Problems, complaints and the law',
        blocks: [
          { p: 'If something is wrong, use the Help page on the portal or contact us first (details below). We will try to settle it fairly and quickly. If we cannot, either of us may use the courts, and you may also complain to the Federal Competition and Consumer Protection Commission (FCCPC) or the Nigerian Communications Commission (NCC).' },
          { p: 'These terms are governed by the laws of the Federal Republic of Nigeria. The courts of Nigeria have jurisdiction.' },
        ],
      },
      {
        h: 'Contact us',
        blocks: [
          { p: '{{legalName}}, {{registration}}' },
          { p: '{{address}}' },
          { p: 'Email: {{email}}. Phone: {{phone}}. Help page: https://{{site}}/help' },
        ],
      },
    ],
  },

  privacy: {
    title: 'Privacy Policy',
    lead: [
      'This policy explains what personal information {{legalName}} (“we”, “us”) collects when you use the {{brand}} service, why, who sees it, how long we keep it, and what rights you have. We follow the Nigeria Data Protection Act 2023 (NDPA) and the rules of the Nigeria Data Protection Commission (NDPC).',
      'In short: we collect what is needed to connect you, take your payment and keep the network safe. We do not sell your information, and we do not read the content of your internet use.',
    ],
    sections: [
      {
        h: 'Who is responsible for your information',
        blocks: [
          { p: '{{legalName}}, {{registration}}, {{address}}, is the data controller. Data protection contact: {{dpo}}, {{email}}.' },
          { p: 'NDPC status: {{ndpcStatus}}.' },
        ],
      },
      {
        h: 'What we collect',
        blocks: [
          { table: {
            head: ['Information', 'Examples', 'Where it comes from'],
            rows: [
              ['Contact and account', 'Phone number; name and email if you give them; a password (stored only in scrambled form) or sign-in codes sent by SMS.', 'You'],
              ['Your device', 'Device (MAC) address, device name, make, operating system and type, browser details (user agent), and the device’s network (IP) address. Many phones use a changing “private” address; we record whichever one it presents.', 'Your device, when it joins the network'],
              ['Your connection', 'When you connect and disconnect, which site and access point, signal strength, the amount of data you send and receive, and for how many minutes you were actively using the connection.', 'Our routers and access points'],
              ['Network activity records', 'For security and fault-finding: the network addresses and ports your device contacted, the protocol and the amount of data, not what was in the traffic.', 'Our routers'],
              ['Payments', 'Order reference, plan, amount, time, status, method (card, bank transfer, wallet, voucher) and the payment provider’s reference. Card numbers and bank-login details are handled by the provider and never reach us.', 'You and the payment provider'],
              ['Your agreement', 'The version of these terms you accepted, the time, and the IP address and browser used.', 'You'],
              ['Help requests', 'What you write to us in a complaint or refund request, and our replies.', 'You'],
              ['Security records', 'Failed sign-ins, blocked attempts, and a tamper-evident log of important actions on the platform.', 'The platform'],
            ],
          } },
          { p: 'We do not collect your precise location, contacts, photos, or the content of your messages, pages or files.' },
        ],
      },
      {
        h: 'Why we use it, and our legal basis',
        blocks: [
          { table: {
            head: ['What we do', 'Why', 'Legal basis (NDPA)'],
            rows: [
              ['Connect your device, count your time and data, apply your plan’s limits', 'To provide the service you bought', 'Contract'],
              ['Take and confirm payments, issue vouchers, give refunds, keep accounts', 'To bill correctly and to keep financial records', 'Contract; legal obligation'],
              ['Send access codes, payment and security messages', 'To deliver the service and keep your account safe', 'Contract; legitimate interest'],
              ['Detect abuse, hotspot sharing, fraud and attacks; keep logs', 'To protect the network, other customers and ourselves', 'Legitimate interest; legal obligation'],
              ['Handle complaints and support', 'To help you and fix faults', 'Contract; legitimate interest'],
              ['Understand use of the network in total (busy times, capacity, faults)', 'To plan and improve the service, using summaries rather than individuals wherever possible', 'Legitimate interest'],
              ['Respond to lawful requests from the police, courts or regulators', 'To obey the law', 'Legal obligation'],
            ],
          } },
          { p: 'We do not use your information for advertising, we do not sell it, and we do not send marketing messages unless you ask us to (you can stop them at any time). The only automated decision we make about you is the one described in the Terms of Use: a check that can end a session when a connection looks shared through a hotspot. You can ask a person to review it.' },
        ],
      },
      {
        h: 'Who we share it with',
        blocks: [
          { ul: [
            'Payment providers that process your payment (for example Paystack, Flutterwave, Monnify, Korapay or Bachs), and your bank. They have their own privacy policies.',
            'Companies that send our text messages and emails, who see your phone number or email address and the message.',
            'Our hosting, network and security suppliers, who run the systems that hold the information, including our server host and Cloudflare, which carries traffic to our website. They may only use it to provide their service to us.',
            'The police, courts, NCC, NDPC or another authority, when the law requires it or when a lawful order or request is made. We check that a request is valid first.',
            'A professional adviser (lawyer, accountant, auditor) under a duty of confidence, or a buyer of the business, who must keep to this policy.',
          ] },
          { p: 'Our staff see only what their job needs. Staff sign-in uses two-step verification and every important action is logged.' },
        ],
      },
      {
        h: 'Sending information abroad',
        blocks: [
          { p: 'Some of our suppliers (for example Cloudflare, and some payment or messaging providers) may process information outside Nigeria. When that happens we use providers that protect it to a standard the NDPA accepts, and we only send what is needed.' },
        ],
      },
      {
        h: 'How long we keep it',
        blocks: [
          { table: {
            head: ['Information', 'How long'],
            rows: [
              ['Network activity records (addresses and ports contacted)', 'Deleted automatically after 14 days, unless the law requires us to keep them longer or they are needed for an investigation'],
              ['Link-level traffic totals for the whole network (not per person)', 'Deleted automatically after 400 days'],
              ['Network device status snapshots', 'Deleted automatically after 30 days'],
              ['Payment and accounting records', 'As long as tax and accounting law require (we keep them for six years)'],
              ['Account, device, session and agreement records', 'While your account or plan is active and for a reasonable period after, to deal with disputes and security. We review and delete or anonymise records we no longer need at least every 24 months'],
              ['Help requests', 'Until resolved and for a reasonable period after'],
              ['Security logs', 'As long as needed for security and to meet legal obligations'],
            ],
          } },
          { p: 'Where the law requires internet and telecoms providers to keep certain connection records for a set period and to give them to the authorities on a lawful request, we keep those records for that period.' },
        ],
      },
      {
        h: 'How we protect it',
        blocks: [
          { ul: [
            'Connections to our website are encrypted (HTTPS).',
            'Passwords are stored only in scrambled form. Payment-provider keys are stored encrypted.',
            'Staff accounts use two-step verification and roles that limit what each person can see or change; only the top-level administrators can change payment settings.',
            'Important actions are written to a tamper-evident log, and the system limits repeated or abusive requests.',
          ] },
          { p: 'No system is perfectly secure. If a breach is likely to harm your rights, we will tell the NDPC within 72 hours, as the NDPA requires, and tell you without undue delay where the risk to you is high.' },
        ],
      },
      {
        h: 'Your rights',
        blocks: [
          { p: 'Under the NDPA you have the right to:' },
          { ul: [
            'know what we hold about you and get a copy;',
            'have wrong information corrected;',
            'ask us to delete information we no longer need, or to restrict how we use it;',
            'object to our use of your information, including for direct marketing, and withdraw your consent where we rely on it;',
            'receive your information in a portable form where the law gives you that right;',
            'ask for human review of an automated decision that affects you;',
            'complain to the Nigeria Data Protection Commission (ndpc.gov.ng) if you think we have not handled your information properly.',
          ] },
          { p: 'To use a right, contact us (details below). We may need to confirm who you are first. We reply as quickly as we can, normally within one month. We can refuse or limit a request where the law allows or requires us to keep the information (for example payment records), and we will explain why.' },
        ],
      },
      {
        h: 'Children',
        blocks: [
          { p: 'The service is meant for adults. A child under 18 may use it only with a parent’s or guardian’s permission, and we ask the parent or guardian to make sure they understand this policy. If we learn that we hold a child’s information without that permission, we will delete it.' },
        ],
      },
      {
        h: 'Cookies and similar storage',
        blocks: [
          { p: 'We do not use advertising or tracking cookies. Our portal stores a few small items in your browser only to work properly, for example your last order reference and last session so that you can come back to your plan, and, for staff, a sign-in token. You can clear them in your browser settings; the portal will still work.' },
        ],
      },
      {
        h: 'Changes to this policy',
        blocks: [
          { p: 'We may update this policy. The version and date at the top show which one applies, and we will tell you about changes that matter, for example when you next connect.' },
        ],
      },
      {
        h: 'Contact us',
        blocks: [
          { p: '{{legalName}}, {{registration}}' },
          { p: '{{address}}' },
          { p: 'Data protection contact: {{dpo}}. Email: {{email}}. Phone: {{phone}}.' },
        ],
      },
    ],
  },
};
