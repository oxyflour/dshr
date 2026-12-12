// The release uses graphemes for live tool descriptions, grouped counts for
// deliverables and Gregorian date parts for its scheduling library.
class Segmenter {
  *segment(input) {
    let index = 0;
    for (const segment of JSON.parse(dshrGraphemes(input))) {
      yield { segment, index, input };
      index += segment.length;
    }
  }
}
class NumberFormat {
  constructor(_locale, options = {}) {
    this.format = value => {
      const [whole, decimal] = String(value).split('.');
      const digits = whole.padStart(options.minimumIntegerDigits ?? 1, '0');
      const grouped = options.useGrouping === false ? digits : digits.replace(/\B(?=(\d{3})+(?!\d))/g, ',');
      return decimal ? grouped + '.' + decimal : grouped;
    };
  }
}
const englishMonths = 'Jan Feb Mar Apr May Jun Jul Aug Sep Oct Nov Dec'.split(' ');
const two = value => String(value).padStart(2, '0');
class DateTimeFormat {
  constructor(locale, options = {}) {
    this.locale = String(locale || 'zh-CN');
    this.options = { ...options };
    this.timeZone = dshrZone(options.timeZone ?? '');
    if (options.dateStyle) Object.assign(this.options, { year: 'numeric', month: 'short', day: 'numeric' });
    if (options.timeStyle) Object.assign(this.options, { hour: '2-digit', minute: '2-digit' });
    this.format = date => this.formatToParts(date).map(part => part.value).join('');
  }
  resolvedOptions() {
    return { locale: this.locale, calendar: 'gregory', numberingSystem: 'latn', ...this.options, timeZone: this.timeZone };
  }
  formatToParts(date = Date.now()) {
    const o = this.options;
    const d = JSON.parse(dshrDate(Number(date), this.timeZone));
    const parts = [];
    const zh = /^zh/i.test(this.locale);
    const literal = value => parts.push({ type: 'literal', value });
    const add = (type, value) => parts.push({ type, value: o[type] === '2-digit' ? two(value) : String(value) });
    const fields = (zh ? ['year', 'month', 'day'] : ['month', 'day', 'year']).filter(key => o[key]);
    if (!fields.length && !o.hour && !o.minute && !o.second && !o.weekday) fields.push('year', 'month', 'day');
    if (o.weekday) add('weekday', d.weekday);
    for (const key of fields) {
      if (parts.length && !zh) literal(o.month === 'short' ? (key === 'year' ? ', ' : ' ') : '/');
      add(key, key === 'month' && !zh && o.month === 'short' ? englishMonths[d.month - 1] : d[key]);
      if (zh) literal({year: '年', month: '月', day: '日'}[key]);
    }
    if (o.era) { literal(' '); add('era', d.year < 1 ? 'BC' : 'AD'); }
    const twelve = o.hour12 ?? (!zh && !o.hourCycle);
    let time = false;
    for (const key of ['hour', 'minute', 'second']) if (o[key]) {
      if (parts.length) literal(time ? ':' : ' ');
      add(key, key === 'hour' && twelve ? d.hour % 12 || 12 : d[key]);
      time = true;
    }
    if (o.fractionalSecondDigits) {
      literal('.');
      add('fractionalSecond', String(new Date(date).getMilliseconds()).padStart(3, '0').slice(0, o.fractionalSecondDigits));
    }
    if (twelve && o.hour) { literal(' '); add('dayPeriod', d.hour < 12 ? 'AM' : 'PM'); }
    if (o.timeZoneName) { literal(' '); add('timeZoneName', d.timeZoneName); }
    return parts;
  }
}
// ECMA-402 permits both call and construct for these two formatters.
function callable(Formatter) {
  return new Proxy(Formatter, { apply: (target, _, args) => Reflect.construct(target, args) });
}
globalThis.Intl = { DateTimeFormat: callable(DateTimeFormat), Segmenter, NumberFormat: callable(NumberFormat),
  supportedValuesOf: key => key === 'timeZone' ? JSON.parse(dshrZones()) : [] };
Date.prototype.toLocaleTimeString = function(locale, options) {
  return new DateTimeFormat(locale, options ?? {hour: '2-digit', minute: '2-digit', second: '2-digit'}).format(this);
};
