// The UI's own templates in English (lists/more/parts.tsx): a few lists
// households start often, loaded when the templates are first shown.
import type { Builtin } from '../parts';

export default [
  {
    id: 'packing',
    name: 'Packing for a trip',
    kind: 'todo',
    items: [
      { text: 'Passport or ID card', important: true, tags: ['papers'] },
      { text: 'Tickets and bookings', important: true, tags: ['papers'] },
      { text: 'Phone charger', tags: ['tech'] },
      { text: 'Plug adapter', tags: ['tech'] },
      { text: 'Headphones', tags: ['tech'] },
      { text: 'Medicines', tags: ['health'] },
      { text: 'Toothbrush and toothpaste', tags: ['wash'] },
      { text: 'Shampoo and soap', tags: ['wash'] },
      { text: 'Sun cream', tags: ['wash'] },
      { text: 'Underwear and socks', tags: ['clothes'] },
      { text: 'Pyjamas', tags: ['clothes'] },
      { text: 'Jacket', tags: ['clothes'] },
      { text: 'Comfortable shoes', tags: ['clothes'] },
      { text: 'Sunglasses' },
      { text: 'Book or e-reader' },
      { text: 'Water bottle' },
      { text: 'Keys', important: true },
    ],
  },
  {
    id: 'cleaning',
    name: 'Weekly cleaning',
    kind: 'chores',
    items: [
      { text: 'Hoover the floors', icon: '🧹', part: 'morning', stars: 2 },
      { text: 'Clean the bathroom', icon: '🧽', stars: 3 },
      { text: 'Change the bed sheets', icon: '🛏️', stars: 2 },
      { text: 'Water the plants', icon: '🪴', stars: 1 },
      { text: 'Take the bins out', icon: '🗑️', part: 'evening', stars: 1 },
      { text: 'Empty the dishwasher', icon: '🍽️', stars: 1 },
      { text: 'Do the laundry', icon: '🧺', stars: 2 },
      { text: 'Tidy your room', icon: '🧸', stars: 1 },
    ],
  },
  {
    id: 'party',
    name: 'A party',
    kind: 'shopping',
    items: [
      { text: 'Crisps', section: 'sweets' },
      { text: 'Nuts', section: 'pantry' },
      { text: 'Bread', section: 'bakery' },
      { text: 'Cheese', section: 'dairy' },
      { text: 'Fruit', section: 'produce' },
      { text: 'Juice', section: 'drinks' },
      { text: 'Sparkling water', section: 'drinks' },
      { text: 'Ice', section: 'frozen' },
      { text: 'Napkins', section: 'household' },
      { text: 'Candles', section: 'household' },
    ],
  },
] satisfies Builtin[];
