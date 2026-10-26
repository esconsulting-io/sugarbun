// CPU-bound: count primes below 2,000,000 by trial division.
export default function (): number {
  let count = 0;
  for (let i = 2; i < 2_000_000; i++) {
    let prime = true;
    for (let j = 2; j * j <= i; j++) {
      if (i % j === 0) {
        prime = false;
        break;
      }
    }
    if (prime) count++;
  }
  return count;
}
