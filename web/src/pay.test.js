import { describe, it, expect } from 'vitest'
import { paystackAccessCode, clock, plainNaira } from './pay'

describe('pay helpers', () => {
  it('only trusts a real Paystack checkout address', () => {
    expect(paystackAccessCode('https://checkout.paystack.com/abc123XYZ')).toBe('abc123XYZ')
    expect(paystackAccessCode('https://checkout.paystack.com/abc123XYZ/')).toBe('abc123XYZ')
    expect(paystackAccessCode('http://checkout.paystack.com/abc123XYZ')).toBeNull()
    expect(paystackAccessCode('https://checkout.paystack.com.evil.example/abc123XYZ')).toBeNull()
    expect(paystackAccessCode('https://evil.example/checkout.paystack.com/abc123XYZ')).toBeNull()
    expect(paystackAccessCode('https://checkout.paystack.com/a b')).toBeNull()
    expect(paystackAccessCode('https://checkout.flutterwave.com/v3/hosted/pay/xyz')).toBeNull()
    expect(paystackAccessCode('not a url')).toBeNull()
    expect(paystackAccessCode('')).toBeNull()
  })
  it('formats the countdown', () => {
    expect(clock(90)).toBe('1:30')
    expect(clock(3725)).toBe('1:02:05')
    expect(clock(5)).toBe('0:05')
    expect(clock(-3)).toBe('0:00')
  })
  it('gives the exact amount to type into a bank app', () => {
    expect(plainNaira(50000)).toBe('500')
    expect(plainNaira(50050)).toBe('500.50')
    expect(plainNaira(50005)).toBe('500.05')
    expect(plainNaira(0)).toBe('0')
  })
})
