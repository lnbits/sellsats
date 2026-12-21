'use strict'
const { h, ref, createApp } = Vue
const { call, followTheme } = window.portBridge
const { request } = window.portBridge
const app = 'sellsats'
const title = 'Sell Sats'
const fields =
  'shop subtitle title description wallet:wallet sendWallet:wallet price:number:10 amount:number:10 currency:text:USD haircut:number:0 live:checkbox auto:checkbox'
const notice =
  'Every Stripe withdrawal pays a mandatory 0.5% developer tribute to lnbits@nostr.com, rounded down to whole sats.'
const filter = ref({})
const message = ref('')
const origin = new URL(location.href).origin
const page = ref({}),
  busy = ref(false),
  error = ref(''),
  result = ref(null)
const view = ref('loading'),
  offset = ref(0)
let key, timer
const url = (id) => origin + '/ext/' + app + '/p/' + id
const card = (...children) => h('section', children)
const note = (text) => h('p', text)
const detail = (x) => h('pre', JSON.stringify(x, null, 2))
const qr = (value) =>
  h('div', { class: 'qr' }, [
    h(QrcodeVue.default, { value, size: 228, level: 'M' }),
  ])
const link = (href, label = href) =>
  button(label, () => request({ action: 'navigation.open_new_tab', url: href }))
async function run(fn) {
  if (busy.value) return
  busy.value = true
  error.value = ''
  try {
    await fn()
  } catch (e) {
    error.value = e.message || 'Operation failed'
  } finally {
    busy.value = false
  }
}
const button = (label, fn) =>
  h(
    'button',
    { type: 'button', disabled: busy.value, onClick: () => run(fn) },
    label,
  )
const labels = {
  wallet: 'Receiving wallet',
  maxAmount: 'Maximum per payment (sats)',
  shop: 'Shop title',
  subtitle: 'Shop description',
  price: 'Price (fiat units or test sats)',
  amount: 'Fixed payout (sats)',
  haircut: 'Haircut (%)',
  live: 'Use Stripe',
  auto: 'Use exchange rate instead of fixed payout',
  sendWallet: 'Payout wallet',
  currency: 'Stripe currency',
}
// The LNbits iframe disallows native form submissions. Validate every field
// explicitly before sending a JSON object through the parent bridge.
function form(spec, submit, handler, initial = {}) {
  const inputs = spec.split(' ').map((item) => {
    const [name, kind = 'text', fallback = ''] = item.split(':')
    let options =
      kind === 'wallet'
        ? page.value.wallets
            .filter((w) => name !== 'sendWallet' || w.type === 'lightning')
            .map((w) => [w.id, w.name])
        : null

    const attrs = {
      name,
      autocomplete: 'off',
      required:
        kind !== 'checkbox' &&
        submit !== 'Filter' &&
        !['description', 'comment', 'name', 'shop', 'subtitle'].includes(name),
      key: name + '-' + (initial[name] ?? fallback),
      onVnodeMounted: ({ el }) => {
        if (kind === 'checkbox') el.checked = initial[name] === true
        else el.value = initial[name] ?? options?.[0]?.[0] ?? fallback
      },
    }
    if (kind === 'number') {
      attrs.min = 0
      if (name === 'rating') attrs.max = 1000
    }
    const input = options
      ? h(
          'select',
          attrs,
          options.map(([id, text]) => h('option', { value: id }, text)),
        )
      : ['comment', 'tags', 'description'].includes(name)
        ? h('textarea', { ...attrs, rows: 2 })
        : h('input', { ...attrs, type: kind })
    return h('label', [
      labels[name] || name[0].toUpperCase() + name.slice(1),
      input,
    ])
  })
  return h('div', { class: 'fields' }, [
    ...inputs,
    h(
      'button',
      {
        type: 'button',
        disabled: busy.value,
        onClick: (event) => {
          const values = {}
          const controls =
            event.currentTarget.parentNode.querySelectorAll('[name]')
          for (const control of controls) {
            if (!control.reportValidity()) return
            values[control.name] =
              control.type === 'checkbox'
                ? control.checked
                : control.type === 'number'
                  ? control.valueAsNumber
                  : control.value
          }
          run(async () => {
            message.value = ''
            await handler(values)
            if (submit === 'Create')
              for (const control of controls) {
                if (
                  ['title', 'description', 'comment', 'name'].includes(
                    control.name,
                  )
                )
                  control.value = ''
              }
          })
        },
      },
      submit,
    ),
  ])
}
async function reload() {
  const params = Object.entries({ ...filter.value, offset: offset.value })
    .map(([k, v]) => k + '=' + encodeURIComponent(v))
    .join('&')
  page.value = await call(
    (view.value === 'owner' ? '/dashboard' : '/view/' + key) + '?' + params,
  )
}
async function action(data) {
  const res = await call('/manage', 'POST', data)
  if (res.checkReceipt) await call('/receipt/' + res.checkReceipt)
  await reload()
  message.value = 'Updated'
}
function pager(more, step) {
  return h('div', [
    offset.value > 0 &&
      button('Previous', () => {
        offset.value = Math.max(0, offset.value - step)
        return reload()
      }),
    more &&
      button('Next', () => {
        offset.value += step
        return reload()
      }),
  ])
}
function entry(e) {
  const manage = (actionName, extra = {}) =>
    action({ action: actionName, id: e.id, ...extra })
  return h('section', { key: e.id }, [
    h('h2', e.title),
    note(e.description),
    note(
      e.price +
        ' ' +
        e.currency +
        ' · ' +
        (e.auto ? 'Exchange rate less ' + e.haircut + '%' : e.amount + ' sats'),
    ),
    h('details', [
      h('summary', 'Delete product'),
      note('Existing orders remain redeemable.'),
      button('Confirm deletion', () => manage('delete')),
    ]),

    button(e.active ? 'Pause' : 'Resume', () => manage('toggle')),
    e.active && link(url(e.id), 'Open public page'),
    h('details', [h('summary', 'Share QR'), note(url(e.id)), qr(url(e.id))]),
    h('details', [
      h('summary', 'Edit listing'),
      form(fields, 'Save', (v) => manage('edit', v), e),
    ]),
    h('details', [
      h('summary', 'Wallet permissions'),
      note(notice),
      form(
        'maxAmount:number:10',
        'Authorize background spending',
        async ({ maxAmount }) => {
          const permission = await request({
            action: 'permissions.request_background_payment',
            grant: {
              walletId: e.sendWallet || e.wallet,
              maxAmount,
              destinationPolicy: 'external_allowed',
            },
          })
          if (!permission.approved)
            throw new Error('Spending permission declined')
          message.value = 'Permission granted'
        },
      ),
    ]),
  ])
}
function record(o) {
  const act = (actionName) =>
    action({ action: actionName, id: o.parent, order: o.id })
  const fee = o.tribute
  return h('article', { key: o.id }, [
    h('strong', o.title || o.id),
    note(
      [
        o.status,
        o.amount + ' ' + (o.currency || 'sats'),
        new Date(o.created * 1000).toLocaleString(),
      ].join(' · '),
    ),
    note('Payout · ' + o.details.payout + ' sats'),
    ['pending', 'paid', 'claimed', 'reserved'].includes(o.status) &&
      link(origin + '/ext/sellsats/r/' + o.id, 'View private receipt'),
    o.status === 'reserved' && [
      note(
        'Payout unconfirmed. Verify the outgoing transfer before any further action.',
      ),
      button('Check payout', () => act('reconcile')),
    ],

    o.status === 'pending' && button('Refresh invoice', () => act('refresh')),
    o.status === 'issuing' &&
      note('Invoice creation interrupted. Check the receiving wallet.'),
    fee && [
      note('Developer tribute · ' + fee.sats + ' sats · ' + fee.status),
      fee.status === 'reserved' &&
        button('Check tribute', () => act('tribute')),
      ['failed', 'invoice unavailable'].includes(fee.status) &&
        button('Retry tribute', () => act('tribute')),
      fee.status === 'due' &&
        button('Send tribute', async () => {
          await call('/receipt/' + o.id)
          await reload()
        }),
    ],
    h('details', [h('summary', 'Details'), detail(o)]),
  ])
}
function owner() {
  const { entries, orders } = page.value
  return [
    note(notice),
    !page.value.providers?.includes('stripe') &&
      note('Stripe is unavailable. Test orders use Lightning only.'),

    button('Refresh', reload),
    card(
      h('details', { open: !entries.length }, [
        h('summary', 'Create · ' + title),
        form(fields, 'Create', (v) =>
          action({ ...v, action: 'create', origin }),
        ),
      ]),
    ),
    h('div', { class: 'columns' }, [
      h('div', entries.filter((e) => !e.deleted).map(entry)),
      card(h('h2', 'Activity'), ...orders.map(record)),
    ]),
    pager(entries.length === 100 || orders.length === 100, 100),
  ]
}
async function poll() {
  clearTimeout(timer)
  const status = await call('/receipt/' + key)
  page.value = status
  if (['pending', 'reserved', 'paid'].includes(status.status))
    timer = setTimeout(() => run(poll), 3000)
}
async function order(values, product = key) {
  result.value = await call('/submit/' + product, 'POST', values)
  key = result.value.id
  view.value = 'receipt'
  page.value = { status: 'pending' }
  await poll()
  await request({
    action: 'navigation.replace',
    path: '/ext/' + app + '/r/' + key,
  })
}
// LNURL uses Bech32 with a fixed HRP and permits longer strings than
// Bitcoin addresses. Encode the current origin and the server's claim path.
function withdrawCode(url) {
  const alphabet = 'QPZRY9X8GF2TVDW0S3JN54KHCE6MUA7L'
  const generators = [
    0x3b6a57b2, 0x26508e6d, 0x1ea119fa, 0x3d4233dd, 0x2a1462b3,
  ]
  let checksum = 1
  function include(word) {
    const top = checksum >>> 25
    checksum = ((checksum & 0x1ffffff) << 5) ^ word
    generators.forEach((g, i) => {
      if ((top >>> i) & 1) checksum ^= g
    })
  }
  for (const c of 'lnurl') include(c.charCodeAt(0) >>> 5)
  include(0)
  for (const c of 'lnurl') include(c.charCodeAt(0) & 31)
  let result = 'LNURL1',
    bits = 0,
    value = 0
  function append(word) {
    include(word)
    result += alphabet[word]
  }
  for (const byte of new TextEncoder().encode(url)) {
    value = (value << 8) | byte
    bits += 8
    while (bits >= 5) {
      bits -= 5
      append((value >>> bits) & 31)
    }
  }
  if (bits) append((value << (5 - bits)) & 31)
  for (let i = 0; i < 6; i++) include(0)
  checksum ^= 1
  for (let i = 5; i >= 0; i--) result += alphabet[(checksum >>> (i * 5)) & 31]
  return result
}
function copy(label, value) {
  return button(label, async () => {
    await Quasar.copyToClipboard(value)
    message.value = 'Copied to clipboard'
  })
}
function receipt() {
  const s = page.value
  const invoice = s.pr || result.value?.pr
  const code = s.withdraw && withdrawCode(origin + s.withdraw)
  return card(
    h('h2', s.status || 'Checking payment'),
    s.title && note(s.title),
    s.status === 'pending' && [
      invoice && [
        qr(invoice),
        invoice.startsWith('https://') && link(invoice, 'Open checkout'),
        copy('Copy payment request', invoice),
        h('details', [h('summary', 'Invoice'), note(invoice)]),
      ],
      button('Check payment', poll),
    ],
    s.confirmation && h('h2', s.confirmation),
    note('Keep this receipt link private.'),
    note(origin + '/ext/' + app + '/r/' + key),
    s.status === 'reserved' &&
      note('Payout pending verification. Do not retry.'),
    s.status === 'claimed' && note('Withdrawal complete'),
    s.withdraw && [
      note(s.sats + ' sats'),
      qr(code),
      copy('Copy LNURL', code),
      h('details', [h('summary', 'Withdrawal code'), note(code)]),
    ],
  )
}
function customerPage() {
  const p = page.value
  return [
    h('header', [h('h2', p.shop || title), note(p.subtitle)]),
    h(
      'div',
      { class: 'products' },
      (p.products || [p]).map((product) =>
        card(
          h('h2', product.title),
          note(product.description),
          h('strong', product.price + ' ' + product.currency),
          note('Receive ' + product.payout + ' sats'),
          button('Buy', () =>
            order(
              {
                expected: product.payout,
                price: product.price,
                currency: product.currency,
              },
              product.id,
            ),
          ),
        ),
      ),
    ),
    pager(offset.value + (p.products?.length || 0) < p.total, 12),
  ]
}
createApp({
  render: () =>
    h('main', [
      h('small', 'LNbits · Development build'),
      h('h1', title),
      message.value && h('p', { role: 'status' }, message.value),
      error.value && h('aside', { role: 'alert' }, error.value),
      view.value === 'loading'
        ? note('Connecting…')
        : view.value === 'owner'
          ? owner()
          : view.value === 'receipt'
            ? receipt()
            : customerPage(),
    ]),
})
  .use(Quasar)
  .mount('#app')
run(async () => {
  const context = await followTheme()
  key = context.routeParams?.receipt || context.routeParams?.id
  if (context.public && context.routeParams?.receipt) {
    view.value = 'receipt'
    await poll()
    return
  }
  page.value = await call(context.public ? '/view/' + key : '/dashboard')
  view.value = context.public ? 'public' : 'owner'
})
